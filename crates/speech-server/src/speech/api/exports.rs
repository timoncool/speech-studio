use super::{
    jobs, joined, json, paths, refuse, safe_file, sp, speech_jobs,
    AppState, AxPath, IntoResponse, Json, Path, Response, State, StatusCode, Value,
};
use crate::speech::jobs::{ExportOpts, ExportRequest};
use std::path::PathBuf;
use axum::http::HeaderMap;
use crate::app::agent::by_agent;

pub(in crate::speech) mod save_safety;
mod render_version;
#[cfg(test)]
mod render_version_tests;
use save_safety::Destination;

#[cfg(test)]
mod save_safety_tests;

#[cfg(test)]
mod personal_package_tests {
    use super::save_safety_tests::PICK;
    use crate::{speech, AppState};
    use axum::{body::{to_bytes, Body}, http::{Request, StatusCode}, Router};
    use serde_json::{json, Value};
    use tower::ServiceExt;
    use uuid::Uuid;

    fn id() -> String { Uuid::new_v4().to_string() }

    async fn send(api: &Router, nonce: &str, body: &Value, window: &str, agent: bool, status: StatusCode) -> Value {
        let mut request = Request::post("/projects/book/package")
            .header("host", "127.0.0.1:8797").header("content-type", "application/json")
            .header("x-speech-window", window).header("x-acting-editor", "one").header("x-acting-nonce", nonce);
        if agent { request = request.header("x-speech-agent", "1"); }
        let response = api.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let actual = response.status();
        let bytes = to_bytes(response.into_body(), 16384).await.unwrap();
        assert_eq!(actual, status, "{}", String::from_utf8_lossy(&bytes));
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn personal_package_checks_review_owner_and_replay() {
        if !crate::mcp::isolated_test("speech::api::exports::personal_package_tests::personal_package_checks_review_owner_and_replay") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().join("workspace");
        std::fs::create_dir(&ws).unwrap();
        std::fs::write(ws.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let state = AppState::new(root.path());
        speech::save(&ws, "book", &speech::from_text("Book", "Text.", "A")).unwrap();
        let api = crate::build_router(state.clone());
        let lease = AppState::author_performance_request(8797, "book", "one", None, Some(1), false).unwrap();
        let response = api.clone().oneshot(lease).await.unwrap();
        let nonce = response.headers()["x-acting-nonce"].to_str().unwrap();
        let public = send(&api, nonce, &json!({"audio":true}), "main", false, StatusCode::OK).await;
        let dir = ws.join("book/exports");
        let file = dir.join(public["file"].as_str().unwrap());
        let original = std::fs::read(&file).unwrap();
        let preview = || json!({"audio":true,"personal":{"op":"preview","request_id":id(),"expected_revision":1,
            "groups":{"notes":true,"samples":false,"transcripts":false}}});
        let request = preview();
        for (window, token, agent) in [("main", nonce, true), ("other", nonce, false), ("main", "", false)] {
            send(&api, token, &request, window, agent, StatusCode::FORBIDDEN).await;
        }
        send(&api, &id(), &request, "main", false, StatusCode::FORBIDDEN).await;
        send(&api, nonce, &json!({"personal":null}), "main", false, StatusCode::BAD_REQUEST).await;
        let review = send(&api, nonce, &request, "main", false, StatusCode::OK).await;
        assert_eq!(send(&api, nonce, &request, "main", false, StatusCode::OK).await, review);
        let commit = |review: &Value| json!({"audio":true,"personal":{"op":"commit","request_id":id(),
            "expected_revision":1,"groups":review["groups"],"preview_id":review["preview_id"],
            "accepted_losses":review["losses"],"confirmed":true}});
        for path in ["/audio", "/personal/groups/samples", "/personal/expected_revision", "/personal/accepted_losses"] {
            let mut changed = commit(&review);
            *changed.pointer_mut(path).unwrap() = match path {
                "/audio" => json!(false),
                "/personal/expected_revision" => json!(2),
                "/personal/accepted_losses" => json!([]),
                _ => json!(true),
            };
            send(&api, nonce, &changed, "main", false, StatusCode::CONFLICT).await;
        }
        let cancel = commit(&review);
        let cancelled = PICK.scope(Box::new(|_| None), send(&api, nonce, &cancel, "main", false, StatusCode::OK)).await;
        assert_eq!(cancelled, json!({"saved":false,"file":null,"bytes":0}));
        assert_eq!(send(&api, nonce, &cancel, "main", false, StatusCode::OK).await, cancelled);
        send(&api, nonce, &commit(&review), "main", false, StatusCode::GONE).await;
        let review = send(&api, nonce, &preview(), "main", false, StatusCode::OK).await;
        let save = commit(&review);
        let target = root.path().join("private.speechproj");
        let destination = target.clone();
        let saved = PICK.scope(Box::new(move |name| {
            assert!(name.unwrap().starts_with("personal-"));
            Some(destination.clone())
        }), send(&api, nonce, &save, "main", false, StatusCode::OK)).await;
        assert_eq!(saved["saved"], true);
        assert_eq!(saved["file"], "private.speechproj");
        assert_eq!(saved["bytes"], target.metadata().unwrap().len());
        assert_eq!(send(&api, nonce, &save, "main", false, StatusCode::OK).await, saved);
        let previous = std::fs::read(&target).unwrap();
        let review = send(&api, nonce, &preview(), "main", false, StatusCode::OK).await;
        let destination = target.clone();
        PICK.scope(Box::new(move |_| Some(destination.clone())),
            send(&api, nonce, &commit(&review), "main", false, StatusCode::INTERNAL_SERVER_ERROR)).await;
        assert_eq!(std::fs::read(&target).unwrap(), previous);
        let review = send(&api, nonce, &preview(), "main", false, StatusCode::OK).await;
        let destination = dir.join("private.speechproj");
        PICK.scope(Box::new(move |_| Some(destination.clone())),
            send(&api, nonce, &commit(&review), "main", false, StatusCode::INTERNAL_SERVER_ERROR)).await;
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert_eq!(std::fs::read(file).unwrap(), original);
        let mut altered = save.clone();
        altered["audio"] = json!(false);
        send(&api, nonce, &altered, "main", false, StatusCode::CONFLICT).await;
        let review = send(&api, nonce, &preview(), "main", false, StatusCode::OK).await;
        let revoked = root.path().join("revoked.speechproj");
        let destination = revoked.clone();
        let owner = AppState::author_performance_request(8797, "book", "one", Some(nonce), None, true).unwrap();
        let headers = owner.headers().clone();
        let closing = state.clone();
        PICK.scope(Box::new(move |_| {
            use futures_util::FutureExt;
            let close = speech::acting_api::close(
                axum::extract::State(closing.clone()), axum::extract::Path("book".into()), headers.clone(),
            );
            assert_eq!(close.now_or_never().unwrap().unwrap(), StatusCode::NO_CONTENT);
            Some(destination.clone())
        }), send(&api, nonce, &commit(&review), "main", false, StatusCode::GONE)).await;
        assert!(!revoked.exists());
        let lease = AppState::author_performance_request(8797, "book", "one", None, Some(1), false).unwrap();
        let response = api.clone().oneshot(lease).await.unwrap();
        let nonce = response.headers()["x-acting-nonce"].to_str().unwrap();
        let review = send(&api, nonce, &preview(), "main", false, StatusCode::OK).await;
        let expired = root.path().join("expired.speechproj");
        let destination = expired.clone();
        PICK.scope(Box::new(move |_| {
            state.acting_leases.set_time(std::time::Instant::now() + std::time::Duration::from_secs(601));
            Some(destination.clone())
        }), send(&api, nonce, &commit(&review), "main", false, StatusCode::GONE)).await;
        assert!(!expired.exists());
    }
}

fn export_retry(body: &Value) -> Result<Option<speech_jobs::ExportRetry>, String> {
    let Some(value) = body.get("retry") else { return Ok(None) };
    let retry: speech_jobs::ExportRetry = serde_json::from_value(value.clone()).map_err(|e| format!("retry: {e}"))?;
    if retry.part_index == 0 || retry.export_id.len() != 64 || !retry.export_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid retry.export_id or retry.part_index".into());
    }
    Ok(Some(retry))
}

fn optional_text(body: &Value, field: &str) -> Result<Option<String>, String> {
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(format!("{field} must be a string")),
    }
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static EPUB_PUBLICATION_BARRIER: speech_jobs::epub_overlay::PublicationHook;
}

fn epub_flag(body: &Value, name: &str) -> Result<bool, String> {
    match body.get(name) {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("'{name}' must be a boolean")),
    }
}

fn parse_epub(body: &Value, project: &crate::speech::project::SpeechProject) -> Result<ExportOpts, String> {
    let chapter = match body.get("chapter") {
        None => None,
        Some(Value::String(id)) if !id.trim().is_empty() => Some(id.clone()),
        Some(_) => return Err("'chapter' must be a non-empty chapter id".into()),
    };
    for name in ["per_block", "per_chapter", "stems", "allow_unvoiced"] {
        if epub_flag(body, name)? {
            return Err(format!("EPUB does not accept {name}"));
        }
    }
    let allow_duration = epub_flag(body, "allow_duration")?;
    if let Some(minutes) = body.get("part_minutes") {
        let minutes = minutes.as_u64().ok_or("'part_minutes' must be a non-negative integer")?;
        if minutes > 0 {
            return Err("EPUB does not accept part_minutes".into());
        }
    }
    for name in ["sample_rate", "bits", "kbps"] {
        if body.get(name).is_some() {
            return Err(format!("EPUB does not accept manual {name}"));
        }
    }
    let opts = ExportOpts {
        format: "epub".into(),
        chapter,
        per_block: false,
        part_minutes: None,
        per_chapter: false,
        stems: false,
        allow_duration,
        allow_unvoiced: false,
        quality: Default::default(),
    };
    speech_jobs::epub_overlay::validate_options(&opts)?;
    speech_jobs::epub_overlay::validate_project_target(project, opts.chapter.as_deref())?;
    Ok(opts)
}

/// POST /projects/{pid}/export {format, chapter?, per_block?, part_minutes?, per_chapter?, stems?, allow_duration?, sample_rate?, bits?, kbps?} —
/// файл экспорта задачей.
pub async fn export(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    if !body.is_object() {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "export body must be an object");
    }
    let project = match crate::speech::load(&st.workspace, &pid) {
        Ok(project) => project,
        Err(e) => return refuse(StatusCode::NOT_FOUND, "no_project", e),
    };
    let chapter = match optional_text(&body, "chapter") {
        Ok(chapter) => chapter,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
    };
    let scope = match body.get("scope") {
        None | Some(Value::Null) => None,
        Some(value) => match speech_jobs::ExportScope::parse(value) {
            Ok(scope) => Some(scope),
            Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
        },
    };
    let template = match optional_text(&body, "template") {
        Ok(template) => template,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
    };
    let subfolder = match optional_text(&body, "subfolder") {
        Ok(subfolder) => subfolder,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
    };
    let format = match body.get("format") {
        None => "wav".to_string(),
        Some(Value::String(format)) if !format.is_empty() => format.clone(),
        Some(_) => return refuse(StatusCode::BAD_REQUEST, "bad_request", "format must be a non-empty string"),
    };
    let opts = if format == "epub" {
        if scope.is_some() || template.is_some() || subfolder.is_some() {
            return refuse(StatusCode::BAD_REQUEST, "bad_request", "EPUB does not accept scope, template or subfolder");
        }
        match parse_epub(&body, &project) {
            Ok(opts) => opts,
            Err(detail) => return refuse(StatusCode::BAD_REQUEST, "bad_request", detail),
        }
    } else {
        ExportOpts {
            format,
            chapter,
            per_block: body.get("per_block").and_then(Value::as_bool).unwrap_or(false),
            part_minutes: body.get("part_minutes").and_then(Value::as_u64).map(|m| m.min(24 * 60) as u32),
            per_chapter: body.get("per_chapter").and_then(Value::as_bool).unwrap_or(false),
            stems: body.get("stems").and_then(Value::as_bool).unwrap_or(false),
            allow_duration: body.get("allow_duration").and_then(Value::as_bool).unwrap_or(false),
            allow_unvoiced: body.get("allow_unvoiced").and_then(Value::as_bool).unwrap_or(false),
            quality: crate::audio::media::Quality {
                rate: body.get("sample_rate").and_then(Value::as_u64).map(|r| r as u32),
                bits: body.get("bits").and_then(Value::as_u64).map(|b| b as u16),
                kbps: body.get("kbps").and_then(Value::as_u64).map(|k| k as u32),
            },
        }
    };
    if opts.format != "epub" {
        if !crate::audio::media::EXPORT_FORMATS.contains(&opts.format.as_str()) {
            return refuse(StatusCode::BAD_REQUEST, "bad_format", t!("media-bad-format", format = opts.format.clone()));
        }
        if let Err(e) = opts.quality.check(&opts.format) {
            return refuse(StatusCode::BAD_REQUEST, "bad_quality", e);
        }
    }
    let retry = match export_retry(&body) {
        Ok(retry) => retry,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
    };
    let request = ExportRequest { scope, template, subfolder, retry };
    if let Err(e) = speech_jobs::validate_export_request(&project, &opts, &request) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", e);
    }
    if opts.format == "epub" {
        if let Err(e) = speech_jobs::epub_overlay::validate_options(&opts) {
            return refuse(StatusCode::BAD_REQUEST, "bad_request", e);
        }
    }
    let p = paths(&st);
    let pid2 = pid.clone();
    #[cfg(test)]
    let publication_hook = EPUB_PUBLICATION_BARRIER.try_with(Clone::clone).ok();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        if opts.format == "epub" {
            #[cfg(test)]
            {
                return speech_jobs::epub_overlay::with_publication_hook(publication_hook, || {
                    speech_jobs::epub_overlay::export(&p, &pid2, &opts, &cb)
                });
            }
            #[cfg(not(test))]
            {
                return speech_jobs::epub_overlay::export(&p, &pid2, &opts, &cb);
            }
        }
        speech_jobs::export_request(&p, &pid2, &opts, &request, &cb)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Export, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

fn resolve_export_parts(file: &str) -> Result<Vec<String>, String> {
    if !safe_file(file) || !save_safety::valid_part(file) {
        return Err(format!("invalid export identifier: {file}"));
    }
    crate::speech::naming::resolve_export_id(file)
}

fn relative_export_path(parts: &[String]) -> String {
    let mut path = PathBuf::new();
    for part in parts {
        path.push(part);
    }
    path.to_string_lossy().into_owned()
}

async fn visible_project(st: &AppState, pid: &str) -> Result<(), Response> {
    use crate::speech::archive_import::{project_state, ImportState};
    let workspace = st.workspace.clone();
    let pid = pid.to_owned();
    match joined(tokio::task::spawn_blocking(move || project_state(&workspace, &pid)).await)? {
        Ok(ImportState::Pending) => Err(refuse(StatusCode::LOCKED, "import_pending", "project import pending")),
        Ok(_) => Ok(()),
        Err(error) => {
            tracing::warn!("export visibility: {error}");
            Err(refuse(StatusCode::SERVICE_UNAVAILABLE, "render_unavailable", "cannot verify project visibility"))
        }
    }
}

// Keep the checked file pinned against replacement through the subsequent open.
async fn check_export(st: &AppState, pid: &str, file: &str, headers: &HeaderMap) -> Result<Option<std::fs::File>, Response> {
    let valid_name = sp::is_pid(pid) && safe_file(file) && save_safety::valid_part(file);
    let pending_parts = if valid_name { resolve_export_parts(file).ok() } else { None };
    if let Some(parts) = pending_parts.as_ref() {
        visible_project(st, pid).await?;
        let base = parts.last().map(String::as_str).unwrap_or(file);
        if speech_jobs::epub_overlay::name_pending(&st.workspace, pid, base) {
            return Err(refuse(StatusCode::NOT_FOUND, "no_file", file));
        }
    }
    if !by_agent(headers) {
        return Ok(None);
    }
    let denied = || refuse(StatusCode::FORBIDDEN, "private_export", "not a verified agent package, EPUB or audio render");
    let parts = pending_parts.ok_or_else(denied)?;
    let workspace = st.workspace.clone();
    let pid = pid.to_owned();
    joined(tokio::task::spawn_blocking(move || {
        let mut pin = None;
        let checked = reveal_export(&workspace, &pid, &parts, |path| {
            use std::io::Read;
            let mut options = std::fs::File::options();
            options.read(true);
            #[cfg(windows)]
            std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ);
            let mut file = options.open(path)?;
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or_default().to_ascii_lowercase();
            let allowed = if ext == "speechproj" {
                crate::speech::package::agent_package(&mut file)?
            } else if ext == "epub" {
                speech_jobs::epub_overlay::verify_agent_epub(&mut file).map_err(std::io::Error::other)?;
                true
            } else if ext == "sha256" {
                speech_jobs::epub_overlay::verify_manifest_pair(&workspace, &pid, &mut file).map_err(std::io::Error::other)?;
                true
            } else if crate::audio::media::EXPORT_FORMATS.contains(&ext.as_str()) {
                use std::io::{Seek, SeekFrom};
                // ZIP readers allow a prefix, including a valid audio header. The
                // end record precedes a comment of at most 65535 bytes.
                let length = file.metadata()?.len();
                let mut tail = vec![0; length.min(22 + u16::MAX as u64) as usize];
                file.seek(SeekFrom::End(-(tail.len() as i64)))?;
                file.read_exact(&mut tail)?;
                if tail.windows(22).enumerate().any(|(offset, record)| {
                    record.starts_with(b"PK\x05\x06")
                        && offset + 22 + u16::from_le_bytes([record[20], record[21]]) as usize == tail.len()
                }) {
                    return Err(std::io::Error::other("archive in audio export"));
                }
                file.rewind()?;
                let mut signature = [0; 8];
                file.read_exact(&mut signature[..4])?;
                match ext.as_str() {
                    "wav" => matches!(&signature[..4], b"RIFF" | b"RF64"),
                    "flac" => &signature[..4] == b"fLaC",
                    "ogg" => &signature[..4] == b"OggS",
                    "mp3" => signature.starts_with(b"ID3") || signature[0] == 0xff && signature[1] & 0xe0 == 0xe0,
                    "m4a" | "m4b" => {
                        file.read_exact(&mut signature[4..])?;
                        &signature[4..] == b"ftyp"
                    }
                    _ => false,
                }
            } else {
                false
            };
            if allowed {
                pin = Some(file);
            }
            Ok(())
        });
        if matches!(checked, Some(Ok(()))) { pin } else { None }
    }).await)?.map(Some).ok_or_else(denied)
}

/// GET /projects/{pid}/exports/{file} — файл экспорта (скачивание).
pub async fn export_file(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>, req: axum::http::Request<axum::body::Body>) -> Response {
    if let Some(response) = render_version::request(&st, &pid, &file, req.uri(), req.method(), req.headers()).await {
        return response;
    }
    let agent_file = by_agent(req.headers())
        && resolve_export_parts(&file).ok().and_then(|parts| parts.last().cloned())
            .and_then(|name| Path::new(&name).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase))
            .is_some_and(|ext| matches!(ext.as_str(), "epub" | "sha256"));
    let _pin = match check_export(&st, &pid, &file, req.headers()).await {
        Ok(pin) => pin,
        Err(response) => return response,
    };
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", pid);
    }
    let parts = match resolve_export_parts(&file) {
        Ok(parts) => parts,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
    };
    let Some(path) = resolve_export_path(&st.workspace, &pid, &parts) else {
        return refuse(StatusCode::NOT_FOUND, "no_file", file);
    };
    let download = parts.last().cloned().unwrap_or(file);
    let mut response = crate::app::serve_file_range(&path, req, Some(download)).await;
    if agent_file && response.status().is_success() {
        response.headers_mut().insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/octet-stream"),
        );
    }
    response
}

/// POST /projects/{pid}/save-export {file, path} — копия файла экспорта туда, куда сказали (агент, «Сохранить как»).
pub async fn save_export(State(st): State<AppState>, AxPath(pid): AxPath<String>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let file = body.get("file").and_then(Value::as_str).unwrap_or("").to_string();
    let target = body.get("path").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
    if !sp::is_pid(&pid) || !safe_file(&file) || !save_safety::valid_part(&file) || target.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "file and path are needed");
    }
    let _pin = match check_export(&st, &pid, &file, &headers).await {
        Ok(pin) => pin,
        Err(response) => return response,
    };
    let parts = match resolve_export_parts(&file) {
        Ok(parts) => parts,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
    };
    save_safety::publish(st.workspace.clone(), pid, vec![relative_export_path(&parts)], Destination::Path(target.into())).await
}

pub(in crate::speech) async fn choose(name: Option<String>) -> Result<Option<PathBuf>, Response> {
    #[cfg(test)]
    let choice = save_safety_tests::PICK.with(|pick| pick(name.as_deref()));
    joined(tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        return choice;
        #[cfg(not(test))]
        match name {
            Some(name) => {
                let mut dialog = rfd::FileDialog::new().set_title(t!("export-save-as")).set_file_name(&name);
                if let Some(ext) = Path::new(&name).extension().and_then(|e| e.to_str()).filter(|e| !e.is_empty()) {
                    dialog = dialog.add_filter(ext.to_uppercase(), &[ext]);
                }
                dialog.save_file()
            }
            None => rfd::FileDialog::new().set_title(t!("export-pick-folder")).pick_folder(),
        }
    }).await)
}

fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(unix)]
    {
        metadata.file_type().is_symlink()
    }
    #[cfg(not(any(windows, unix)))]
    {
        metadata.file_type().is_symlink()
    }
}

const EXPORT_WALK_DEPTH: usize = 40;

fn walk_export_files(dir: &Path, prefix: &mut Vec<String>, out: &mut Vec<(Vec<String>, PathBuf)>) {
    let Ok(metadata) = std::fs::symlink_metadata(dir) else { return };
    if !metadata.is_dir() || is_reparse_point(&metadata) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else { continue };
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else { continue };
        if is_reparse_point(&metadata) {
            continue;
        }
        if metadata.is_dir() {
            if prefix.len() < EXPORT_WALK_DEPTH {
                prefix.push(name);
                walk_export_files(&path, prefix, out);
                prefix.pop();
            }
        } else if metadata.is_file() {
            let mut parts = prefix.clone();
            parts.push(name);
            if crate::speech::naming::export_id(&parts).is_ok() {
                out.push((parts, path));
            }
        }
    }
}

fn export_files(dir: &Path) -> Vec<(Vec<String>, PathBuf)> {
    if let Some(project) = dir.parent() {
        let Ok(metadata) = std::fs::symlink_metadata(project) else { return Vec::new() };
        if !metadata.is_dir() || is_reparse_point(&metadata) {
            return Vec::new();
        }
    }
    let mut out = Vec::new();
    walk_export_files(dir, &mut Vec::new(), &mut out);
    out
}

/// GET /projects/{pid}/exports — файлы экспорта проекта: имя, размер, время; новые сверху.
pub async fn exports_list(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", pid);
    }
    if let Err(response) = visible_project(&st, &pid).await {
        return response;
    }
    let dir = st.workspace.join(&pid).join("exports");
    let mut files: Vec<Value> = speech_jobs::epub_overlay::with_publication_read(&st.workspace, &pid, |pending| {
        export_files(&dir).into_iter().filter_map(|(parts, path)| {
            let name = parts.last()?;
            if pending.contains(&speech_jobs::epub_overlay::publication_name(name)) {
                return None;
            }
            let meta = std::fs::symlink_metadata(&path).ok()?;
            if !meta.is_file() || is_reparse_point(&meta) {
                return None;
            }
            let mtime = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
            let id = crate::speech::naming::export_id(&parts).ok()?;
            Some(json!({ "file": id, "bytes": meta.len(), "mtime": mtime }))
        }).collect()
    });
    files.sort_by(|a, b| b["mtime"].as_u64().cmp(&a["mtime"].as_u64()));
    Json(json!({ "files": files, "dir": dir.to_string_lossy() })).into_response()
}

/// GET /renders — the audio files built for every Speech project, newest first, with whether a recipe is beside each.
pub async fn renders(State(st): State<AppState>) -> Response {
    let workspace = st.workspace.clone();
    let res = joined(tokio::task::spawn_blocking(move || {
        let mut out: Vec<Value> = Vec::new();
        for entry in std::fs::read_dir(&workspace).into_iter().flatten().flatten() {
            let pid = entry.file_name().to_string_lossy().into_owned();
            use crate::speech::archive_import::{project_state, ImportState};
            if !sp::is_pid(&pid) {
                continue;
            }
            match project_state(&workspace, &pid) {
                Ok(ImportState::Pending) => continue,
                Ok(_) => {}
                Err(error) => return Err(error),
            }
            let exports = entry.path().join("exports");
            let listing = export_files(&exports);
            if listing.is_empty() {
                continue;
            }
            // only the project's kind and name are needed: a book's whole project is not parsed for them
            #[derive(serde::Deserialize)]
            struct Head {
                kind: String,
                #[serde(default)]
                name: String,
            }
            let Some(project) = std::fs::read(crate::speech::project_path(&workspace, &pid)).ok().and_then(|b| serde_json::from_slice::<Head>(&b).ok()).filter(|h| h.kind == sp::KIND) else { continue };
            for (parts, path) in listing {
                let Some(ext) = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase) else { continue };
                if !crate::audio::media::EXPORT_FORMATS.contains(&ext.as_str()) {
                    continue;
                }
                let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
                if !meta.is_file() || is_reparse_point(&meta) {
                    continue;
                }
                let mtime = meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
                let Some(name) = parts.last().cloned() else { continue };
                let Some(id) = crate::speech::naming::export_id(&parts).ok() else { continue };
                let recipe_path = path.with_file_name(format!("{name}.recipe.json"));
                let recipe_parts = {
                    let mut parts = parts[..parts.len() - 1].to_vec();
                    parts.push(format!("{name}.recipe.json"));
                    parts
                };
                let recipe = std::fs::symlink_metadata(&recipe_path).ok()
                    .filter(|meta| meta.is_file() && !is_reparse_point(meta))
                    .and_then(|_| crate::speech::naming::export_id(&recipe_parts).ok());
                out.push(json!({
                    "pid": pid, "project": project.name, "file": id, "bytes": meta.len(), "mtime": mtime,
                    "recipe": recipe,
                }));
            }
        }
        out.sort_by_key(|v| std::cmp::Reverse(v["mtime"].as_u64().unwrap_or(0)));
        Ok(out)
    })
    .await);
    match res {
        Ok(Ok(v)) => Json(json!({ "renders": v })).into_response(),
        Ok(Err(error)) => AppState::import_error(error),
        Err(r) => r,
    }
}

fn reveal_export<T>(
    workspace: &Path,
    pid: &str,
    parts: &[String],
    reveal: impl FnOnce(&Path) -> std::io::Result<T>,
) -> Option<std::io::Result<T>> {
    if parts.is_empty() {
        return None;
    }
    let workspace = std::path::absolute(workspace).ok()?;
    let project = workspace.join(pid);
    let exports = project.join("exports");
    let mut path = exports.clone();
    let mut entries = vec![(workspace.clone(), true), (project.clone(), true), (exports.clone(), true)];
    for part in &parts[..parts.len() - 1] {
        path.push(part);
        entries.push((path.clone(), true));
    }
    path.push(&parts[parts.len() - 1]);
    entries.push((path.clone(), false));
    #[cfg(windows)]
    let mut pins = Vec::new();
    for (entry, directory) in entries {
        #[cfg(windows)]
        {
            use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
            use windows_sys::Win32::Storage::FileSystem::{
                GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
            };
            // Keep each component pinned against renames until Explorer has been started.
            let handle = std::fs::File::options().access_mode(0)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&entry).ok()?;
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: handle and info are live for the duration of the call.
            if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0
                || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
                || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
                || (!directory && info.nNumberOfLinks != 1)
            {
                return None;
            }
            pins.push(handle);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = entry.symlink_metadata().ok()?;
            if (directory && !metadata.is_dir()) || (!directory && (!metadata.is_file() || metadata.nlink() != 1)) {
                return None;
            }
        }
    }
    let mut expected = workspace.canonicalize().ok()?.join(pid).join("exports");
    for part in parts {
        expected.push(part);
    }
    let actual = path.canonicalize().ok()?;
    (actual == expected).then(|| reveal(&actual))
}

fn resolve_export_path(workspace: &Path, pid: &str, parts: &[String]) -> Option<PathBuf> {
    let mut resolved = None;
    let checked = reveal_export(workspace, pid, parts, |path| {
        resolved = Some(path.to_path_buf());
        Ok(())
    })?;
    checked.ok()?;
    resolved
}

/// POST /projects/{pid}/exports/{file}/reveal — показать файл в проводнике.
pub async fn export_reveal(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>, headers: HeaderMap) -> Response {
    let _pin = match check_export(&st, &pid, &file, &headers).await {
        Ok(pin) => pin,
        Err(response) => return response,
    };
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::NOT_FOUND, "no_file", file);
    }
    let parts = match resolve_export_parts(&file) {
        Ok(parts) => parts,
        Err(_) => return refuse(StatusCode::NOT_FOUND, "no_file", file),
    };
    let reveal = crate::app::file_revealer();
    let workspace = st.workspace.clone();
    let result = tokio::task::spawn_blocking(move || reveal_export(&workspace, &pid, &parts, reveal)).await;
    let reason = match result {
        Ok(None) => return refuse(StatusCode::NOT_FOUND, "no_file", file),
        Ok(Some(Ok(()))) => return Json(json!({ "ok": true })).into_response(),
        Ok(Some(Err(error))) => error.to_string(),
        Err(error) => error.to_string(),
    };
    refuse(StatusCode::INTERNAL_SERVER_ERROR, "reveal_failed", t!("speech-reveal-failed", reason = reason))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Request};
    use std::fs;
    use std::io;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tower::ServiceExt;

    #[test]
    fn retry_accepts_only_a_plan_id_and_positive_index() {
        let id = "a".repeat(64);
        assert!(export_retry(&json!({})).unwrap().is_none());
        let retry = export_retry(&json!({"retry":{"export_id":id,"part_index":2}})).unwrap().unwrap();
        assert_eq!((retry.export_id, retry.part_index), (id.clone(), 2));
        for invalid in [json!(null), json!({"export_id":id,"part_index":0}),
            json!({"export_id":"../other","part_index":1}), json!({"export_id":id,"part_index":2,"path":"x"})] {
            assert!(export_retry(&json!({"retry":invalid})).is_err());
        }
    }

    const FILE: &str = "Диктор 2, Intro.part.wav";

    struct Studio {
        root: tempfile::TempDir,
        exports: PathBuf,
        router: axum::Router,
        calls: Arc<AtomicUsize>,
    }

    impl Studio {
        fn new() -> Self {
            Self::in_root(tempfile::tempdir().unwrap())
        }

        fn in_root(root: tempfile::TempDir) -> Self {
            let state = AppState::new(root.path());
            let exports = state.workspace.join("book1").join("exports");
            fs::create_dir_all(&exports).unwrap();
            fs::write(exports.join(FILE), b"RIFF").unwrap();
            Self { root, exports, router: crate::build_router(state), calls: Arc::new(AtomicUsize::new(0)) }
        }

        async fn reveal(&self, pid: &str, file: &str, spawn: impl Fn(Command) -> io::Result<()> + Send + Sync + 'static) -> (StatusCode, Value) {
            let encoded = percent_encoding::utf8_percent_encode(file, percent_encoding::NON_ALPHANUMERIC);
            let request = Request::post(format!("/projects/{pid}/exports/{encoded}/reveal"))
                .header(header::HOST, "127.0.0.1:8797")
                .body(Body::empty()).unwrap();
            let calls = self.calls.clone();
            let fake = Arc::new(move |command| {
                calls.fetch_add(1, Ordering::SeqCst);
                spawn(command)
            });
            let response = crate::app::REVEAL_SPAWN.scope(fake, self.router.clone().oneshot(request)).await.unwrap();
            let status = response.status();
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            (status, serde_json::from_slice(&bytes).unwrap())
        }

        async fn rejected(&self, pid: &str, file: &str) {
            let (status, body) = self.reveal(pid, file, |_| Ok(())).await;
            assert_eq!(self.calls.load(Ordering::SeqCst), 0);
            assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
            assert_eq!(body["error"], "no_file");
        }

        async fn send(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
            let request = Request::builder()
                .method(method)
                .uri(uri)
                .header(header::HOST, "127.0.0.1:8797")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string())).unwrap();
            let response = self.router.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
        }

        async fn get_bytes(&self, uri: &str) -> (StatusCode, Vec<u8>) {
            let request = Request::get(uri).header(header::HOST, "127.0.0.1:8797").body(Body::empty()).unwrap();
            let response = self.router.clone().oneshot(request).await.unwrap();
            let status = response.status();
            (status, to_bytes(response.into_body(), usize::MAX).await.unwrap().to_vec())
        }
    }

    #[tokio::test]
    async fn reveal_missing_file() {
        Studio::new().rejected("book1", "missing.wav").await;
    }

    #[tokio::test]
    async fn reveal_invalid_names() {
        let studio = Studio::new();
        for name in ["../outside.wav", r"..\outside.wav", "file:stream", "a/b.wav"] {
            studio.rejected("book1", name).await;
        }
        studio.rejected("bad-id", FILE).await;
    }

    #[tokio::test]
    async fn reveal_links() {
        #[cfg(unix)]
        use std::os::unix::fs::{symlink as symlink_file, symlink as symlink_dir};
        #[cfg(windows)]
        use std::os::windows::fs::{symlink_dir, symlink_file};

        let studio = Studio::new();
        let outside = studio.root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join(FILE), b"outside").unwrap();
        fs::hard_link(outside.join(FILE), studio.exports.join("alias.wav")).unwrap();
        studio.rejected("book1", "alias.wav").await;
        let link = studio.exports.join("link.wav");
        let result = symlink_file(outside.join(FILE), &link);
        #[cfg(windows)]
        if result.as_ref().is_err_and(|e| e.raw_os_error() == Some(1314)) {
            eprintln!("symlink_file: {}", result.unwrap_err());
            return;
        }
        result.unwrap();
        studio.rejected("book1", "link.wav").await;
        let project = studio.exports.parent().unwrap();
        symlink_dir(project, project.with_file_name("book2")).unwrap();
        studio.rejected("book2", FILE).await;
        fs::rename(&studio.exports, studio.root.path().join("original")).unwrap();
        symlink_dir(&outside, &studio.exports).unwrap();
        studio.rejected("book1", FILE).await;
    }

    #[tokio::test]
    async fn reveal_nested_links_is_rejected() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink as symlink_dir;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_dir;

        let studio = Studio::new();
        let outside = studio.root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join(FILE), b"outside").unwrap();
        let result = symlink_dir(&outside, studio.exports.join("linked-dir"));
        #[cfg(windows)]
        if result.as_ref().is_err_and(|e| e.raw_os_error() == Some(1314)) {
            eprintln!("symlink_dir: {}", result.unwrap_err());
            return;
        }
        result.unwrap();
        let id = crate::speech::naming::export_id(&["linked-dir".to_string(), FILE.to_string()]).unwrap();
        studio.rejected("book1", &id).await;
    }

    #[tokio::test]
    async fn reveal_start_failure() {
        let _language = crate::i18n::test_language("ru");
        let studio = Studio::new();
        let (status, body) = studio.reveal("book1", FILE, |_| Err(io::Error::other("mock refusal"))).await;
        assert_eq!(studio.calls.load(Ordering::SeqCst), 1);
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["error"], "reveal_failed");
        assert_eq!(body["detail"], t!("speech-reveal-failed", reason = "mock refusal"));
        assert!(body["detail"].as_str().unwrap().contains("mock refusal"));
    }

    #[tokio::test]
    async fn reveal_join_failure() {
        let studio = Studio::new();
        let (status, body) = studio.reveal("book1", FILE, |_| panic!("mock join failure")).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["error"], "reveal_failed");
        assert!(body["detail"].as_str().unwrap().contains("mock join failure"));
    }

    #[tokio::test]
    async fn reveal_success() {
        let studio = Studio::new();
        assert_reveal_success(&studio, FILE, studio.exports.join(FILE)).await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn reveal_with_different_temp_directory_case() {
        let parent = tempfile::tempdir().unwrap();
        fs::create_dir(parent.path().join("Temp")).unwrap();
        let studio = Studio::in_root(tempfile::tempdir_in(parent.path().join("TEMP")).unwrap());
        assert_reveal_success(&studio, FILE, studio.exports.join(FILE)).await;
    }

    async fn assert_reveal_success(studio: &Studio, file: &str, path: PathBuf) {
        let (status, body) = studio.reveal("book1", file, move |command| {
            let args = command.get_args().collect::<Vec<_>>();
            #[cfg(windows)]
            {
                assert_eq!(command.get_program(), "explorer.exe");
                let canonical = path.canonicalize().unwrap();
                let expected = match canonical.to_str().unwrap() {
                    unc if unc.starts_with(r"\\?\UNC\") => unc.replacen(r"\\?\UNC\", r"\\", 1),
                    drive => drive.trim_start_matches(r"\\?\").to_owned(),
                };
                assert_eq!(args, ["/select,", expected.as_str()]);
            }
            #[cfg(target_os = "macos")]
            {
                assert_eq!(command.get_program(), "open");
                assert_eq!(args, [std::ffi::OsStr::new("-R"), path.canonicalize().unwrap().as_os_str()]);
            }
            #[cfg(all(not(windows), not(target_os = "macos")))]
            {
                assert_eq!(command.get_program(), "xdg-open");
                assert_eq!(args, [path.parent().unwrap().canonicalize().unwrap().as_os_str()]);
            }
            Ok(())
        }).await;
        assert_eq!(studio.calls.load(Ordering::SeqCst), 1);
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({ "ok": true }));
    }

    #[tokio::test]
    async fn nested_export_ids_resolve_for_list_download_renders_reveal_save_and_folder() {
        let studio = Studio::new();
        let workspace = studio.root.path().join("workspace");
        let speech = sp::from_text("Book", "Page.", "N");
        crate::speech::save(&workspace, "book1", &speech).unwrap();
        let nested_dir = studio.exports.join("set").join("a");
        fs::create_dir_all(&nested_dir).unwrap();
        fs::write(nested_dir.join(FILE), b"nested").unwrap();
        let nested_recipe_name = format!("{FILE}.recipe.json");
        fs::write(nested_dir.join(&nested_recipe_name), b"nested recipe").unwrap();
        let root_recipe_name = nested_recipe_name.clone();
        fs::write(studio.exports.join(&root_recipe_name), b"root recipe").unwrap();
        let nested_id = crate::speech::naming::export_id(&["set".to_string(), "a".to_string(), FILE.to_string()]).unwrap();
        let nested_recipe_id = crate::speech::naming::export_id(&["set".to_string(), "a".to_string(), nested_recipe_name.clone()]).unwrap();
        assert!(safe_file(&nested_id));
        assert_ne!(nested_id, FILE);
        assert_eq!(crate::speech::naming::resolve_export_id(&nested_id).unwrap(),
            vec!["set".to_string(), "a".to_string(), FILE.to_string()]);

        let (status, listing) = studio.send("GET", "/projects/book1/exports", Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        let listed = listing["files"].as_array().unwrap();
        assert!(listed.iter().any(|file| file["file"] == FILE));
        assert!(listed.iter().any(|file| file["file"] == nested_id));
        assert!(listed.iter().all(|file| safe_file(file["file"].as_str().unwrap())));

        let encoded = percent_encoding::utf8_percent_encode(&nested_id, percent_encoding::NON_ALPHANUMERIC).to_string();
        let (status, bytes) = studio.get_bytes(&format!("/projects/book1/exports/{encoded}")).await;
        assert_eq!((status, bytes.as_slice()), (StatusCode::OK, &b"nested"[..]));
        let root = percent_encoding::utf8_percent_encode(FILE, percent_encoding::NON_ALPHANUMERIC).to_string();
        let (status, bytes) = studio.get_bytes(&format!("/projects/book1/exports/{root}")).await;
        assert_eq!((status, bytes.as_slice()), (StatusCode::OK, &b"RIFF"[..]));

        let (status, renders) = studio.send("GET", "/renders", Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        let renders = renders["renders"].as_array().unwrap();
        let root_render = renders.iter().find(|render| render["file"] == FILE).unwrap();
        assert_eq!(root_render["recipe"], root_recipe_name);
        let nested_render = renders.iter().find(|render| render["file"] == nested_id).unwrap();
        assert_eq!(nested_render["recipe"], nested_recipe_id);
        assert_ne!(nested_render["recipe"], root_recipe_name);

        assert_reveal_success(&studio, &nested_id, nested_dir.join(FILE)).await;

        let destination = studio.root.path().join("saved-from-list.wav");
        let (status, reply) = studio.send(
            "POST", "/projects/book1/save-export",
            json!({"file": nested_id.clone(), "path": destination}),
        ).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(fs::read(&destination).unwrap(), b"nested");

        fs::create_dir(studio.root.path().join("copied")).unwrap();
        let copied = studio.root.path().join("copied");
        let (status, reply) = studio.send(
            "POST", "/projects/book1/exports-to-folder",
            json!({"files": [nested_id.clone()], "folder": copied}),
        ).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(fs::read(copied.join(FILE)).unwrap(), b"nested");

        let picked = studio.root.path().join("picked.wav");
        let pick_path = picked.clone();
        let expected_name = FILE.to_string();
        let pick: Box<dyn Fn(Option<&str>) -> Option<PathBuf> + Send + Sync> = Box::new(move |name| {
            assert_eq!(name, Some(expected_name.as_str()));
            Some(pick_path.clone())
        });
        let uri = format!("/projects/book1/exports/{encoded}/save-as");
        let request = Request::post(uri).header(header::HOST, "127.0.0.1:8797").body(Body::empty()).unwrap();
        let response = super::save_safety_tests::PICK.scope(pick, studio.router.clone().oneshot(request)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(fs::read(picked).unwrap(), b"nested");
    }

    #[tokio::test]
    async fn export_refuses_bad_scope_and_names_before_enqueue() {
        let studio = Studio::new();
        let speech = sp::from_text("Book", "Page.", "N");
        let block = speech.chapters[0].blocks[0].id.clone();
        crate::speech::save(&studio.root.path().join("workspace"), "book1", &speech).unwrap();
        for body in [
            json!({"format": "wav", "scope": {"kind": "blocks", "ids": []}}),
            json!({"format": "wav", "scope": {"kind": "blocks", "ids": [block.clone()]}, "chapter": speech.chapters[0].id.clone()}),
            json!({"format": "wav", "scope": "project"}),
            json!({"format":"wav", "retry":{"export_id":"a".repeat(64),"part_index":0}}),
            json!({"format":"wav", "retry":{"export_id":"a".repeat(64),"part_index":1,"file":"Book.wav"}}),
            json!({"format": "wav", "scope": {"kind": "blocks", "ids": ["unknown"]}}),
            json!({"format": "wav", "chapter": 42}),
            json!({"format": "wav", "subfolder": "../outside"}),
            json!({"format": "wav", "template": "{speaker}"}),
            json!({"format": "epub", "scope": {"kind": "project"}}),
            json!({"format": "epub", "subfolder": "Nested"}),
            json!({"format":"epub", "retry":{"export_id":"a".repeat(64),"part_index":1}}),
        ] {
            let (status, reply) = studio.send("POST", "/projects/book1/export", body.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {reply}");
            assert_eq!(reply["error"], "bad_request", "{body}: {reply}");
        }
    }
}

/// POST /projects/{pid}/exports/{file}/save-as — системный диалог «Сохранить как» и копия туда; отмена — `{path: null}`.
pub async fn export_save_as(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>, headers: HeaderMap) -> Response {
    let _pin = match check_export(&st, &pid, &file, &headers).await {
        Ok(pin) => pin,
        Err(response) => return response,
    };
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::NOT_FOUND, "no_file", file);
    }
    let parts = match resolve_export_parts(&file) {
        Ok(parts) => parts,
        Err(_) => return refuse(StatusCode::NOT_FOUND, "no_file", file),
    };
    if resolve_export_path(&st.workspace, &pid, &parts).is_none() {
        return refuse(StatusCode::NOT_FOUND, "no_file", file);
    }
    let name = parts.last().cloned().unwrap_or_default();
    let source = relative_export_path(&parts);
    match choose(Some(name)).await {
        Ok(Some(dst)) => save_safety::publish(st.workspace.clone(), pid, vec![source], Destination::File(dst)).await,
        Ok(None) => Json(json!({ "path": null })).into_response(),
        Err(response) => response,
    }
}

/// POST /projects/{pid}/exports-to-folder {files, folder?} — копии файлов экспорта в папку (без `folder` — выбрать
/// системным диалогом); `{folder: null}` — выбор отменён.
pub async fn exports_to_folder(State(st): State<AppState>, AxPath(pid): AxPath<String>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", pid);
    }
    let Some(items) = body.get("files").and_then(Value::as_array).filter(|a| !a.is_empty()) else {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "files are needed");
    };
    let mut files = Vec::with_capacity(items.len());
    let mut pins = Vec::new();
    for item in items {
        let Some(file) = item.as_str().filter(|f| save_safety::valid_part(f)) else {
            return refuse(StatusCode::BAD_REQUEST, "bad_request", "invalid export path");
        };
        let encoded = crate::speech::naming::is_encoded_export_id(file);
        match check_export(&st, &pid, file, &headers).await {
            Ok(Some(pin)) => pins.push(pin),
            Ok(None) => {}
            Err(response) => return response,
        }
        if encoded {
            let parts = match crate::speech::naming::resolve_export_id(file) {
                Ok(parts) => parts,
                Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
            };
            files.push(relative_export_path(&parts));
        } else {
            files.push(file.to_owned());
        }
    }
    let folder = match body.get("folder") {
        Some(Value::String(folder)) if !folder.trim().is_empty() => PathBuf::from(folder),
        None | Some(Value::Null) => match choose(None).await {
            Ok(Some(folder)) => folder,
            Ok(None) => return Json(json!({ "folder": null })).into_response(),
            Err(response) => return response,
        },
        _ => return refuse(StatusCode::BAD_REQUEST, "bad_request", "invalid folder"),
    };
    save_safety::publish(st.workspace.clone(), pid, files, Destination::Folder(folder)).await
}

#[cfg(test)]
mod epub_publication_tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Method, Request, StatusCode};
    use axum::Router;
    use crate::speech::SpeechPaths;
    use std::fs;
    use std::io::Read;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar};
    use tower::ServiceExt;

    struct Gate {
        stage: &'static str,
        arrived: Arc<tokio::sync::Notify>,
        state: Arc<(std::sync::Mutex<bool>, Condvar)>,
    }

    impl Gate {
        fn new(stage: &'static str) -> Self {
            Self {
                stage,
                arrived: Arc::new(tokio::sync::Notify::new()),
                state: Arc::new((std::sync::Mutex::new(false), Condvar::new())),
            }
        }

        fn hook(&self) -> speech_jobs::epub_overlay::PublicationHook {
            let state = self.state.clone();
            let arrived = self.arrived.clone();
            let stage = self.stage;
            Arc::new(move |called| {
                if called != stage {
                    return Ok(());
                }
                let (lock, cv) = &*state;
                let mut guard = lock.lock().unwrap();
                arrived.notify_one();
                while !*guard {
                    guard = cv.wait(guard).unwrap();
                }
                Ok(())
            })
        }

        fn release(&self) {
            let (lock, cv) = &*self.state;
            let mut guard = lock.lock().unwrap();
            *guard = true;
            cv.notify_all();
        }
    }

    impl Drop for Gate {
        fn drop(&mut self) {
            self.release();
        }
    }

    fn request(method: Method, path: &str, body: Option<Value>, extra: &[(&str, &str)]) -> Request<Body> {
        let mut builder = Request::builder().method(method).uri(path).header(header::HOST, "127.0.0.1:8797");
        if body.is_some() {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
        }
        for (name, value) in extra {
            builder = builder.header(*name, *value);
        }
        builder.body(body.map_or_else(Body::empty, |value| Body::from(value.to_string()))).unwrap()
    }

    async fn call(app: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, axum::body::Bytes) {
        let response = app.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, headers, body)
    }

    async fn json_call(app: &Router, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (status, _, bytes) = call(app, request(method, path, body, &[])).await;
        let value = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap_or(Value::Null) };
        (status, value)
    }

    fn export_request(pid: &str, format: &str) -> Request<Body> {
        request(Method::POST, &format!("/projects/{pid}/export"), Some(json!({ "format": format })), &[])
    }

    async fn wait_done(state: &AppState, job_id: &str, status: &str) -> Value {
        let done = state.jobs.wait(job_id, 10).await.unwrap();
        assert_eq!(done["status"], status, "{done}");
        done
    }

    async fn start_export_with_gate(state: &AppState, app: &Router, pid: &str, gate: &Gate) -> String {
        let response = EPUB_PUBLICATION_BARRIER.scope(gate.hook(), app.clone().oneshot(export_request(pid, "epub"))).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let id = body["job_id"].as_str().unwrap().to_string();
        tokio::select! {
            () = gate.arrived.notified() => {}
            snapshot = state.jobs.wait(&id, 10) => panic!("export did not reach {}: {snapshot:?}", gate.stage),
        }
        id
    }

    fn setup_project(root: &Path, name: &str) -> (AppState, Router, String, SpeechPaths) {
        let state = AppState::new(root);
        let (paths, pid, _) = speech_jobs::epub_overlay::test_ready_project(root, name, "# One\nFirst line.\n# Two\nSecond line.");
        let app = crate::build_router(state.clone());
        (state, app, pid, paths)
    }

    fn put_previous_pair(exports: &Path) -> (Vec<u8>, Vec<u8>) {
        let old_epub = b"previous book bytes".to_vec();
        let old_manifest = b"previous checksum bytes".to_vec();
        fs::write(exports.join("Previous.epub"), &old_epub).unwrap();
        fs::write(exports.join("Previous.sha256"), &old_manifest).unwrap();
        fs::write(exports.join("keep.txt"), b"foreign export").unwrap();
        (old_epub, old_manifest)
    }

    async fn assert_pair_hidden(app: &Router, state: &AppState, pid: &str, file: &str, manifest: &str, copies: &Path, old: &(Vec<u8>, Vec<u8>)) {
        let (status, listed) = json_call(app, Method::GET, &format!("/projects/{pid}/exports"), None).await;
        assert_eq!(status, StatusCode::OK);
        let names: Vec<_> = listed["files"].as_array().unwrap().iter().filter_map(|f| f["file"].as_str()).collect();
        for name in [file, manifest] {
            assert!(!names.contains(&name), "{name} visible while publication is held: {names:?}");
            for range in [None, Some("bytes=0-1")] {
                let extra = range.map_or_else(Vec::new, |r| vec![("range", r)]);
                let path = format!("/projects/{pid}/exports/{}", percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC));
                let (status, _, _) = call(app, request(Method::GET, &path, None, &extra)).await;
                assert!(!status.is_success(), "{name} served range {range:?}: {status}");
            }
            let target = copies.join(format!("copy-{name}"));
            let (status, _, _) = call(app, request(Method::POST, &format!("/projects/{pid}/save-export"),
                Some(json!({ "file": name, "path": target })), &[])).await;
            assert!(!status.is_success());
            assert!(!target.exists(), "save-export created {target:?}");
            let save_as_path = format!("/projects/{pid}/exports/{}/save-as",
                percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC));
            let save_as = super::save_safety_tests::PICK.scope(
                Box::new(|_| -> Option<PathBuf> { panic!("save dialog must not open for a hidden EPUB pair") }),
                call(app, request(Method::POST, &save_as_path, Some(json!({})), &[])),
            ).await;
            assert!(!save_as.0.is_success());
            let reveal_path = format!("/projects/{pid}/exports/{}/reveal",
                percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC));
            let calls = Arc::new(AtomicUsize::new(0));
            let seen = calls.clone();
            let fake = Arc::new(move |_command: std::process::Command| -> std::io::Result<()> {
                seen.fetch_add(1, Ordering::SeqCst);
                Ok(())
            });
            let revealed = crate::app::REVEAL_SPAWN.scope(fake, call(app, request(Method::POST, &reveal_path, Some(json!({})), &[]))).await;
            assert!(!revealed.0.is_success());
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        }
        let mixed = copies.join("mixed");
        let (status, _, _) = call(app, request(Method::POST, &format!("/projects/{pid}/exports-to-folder"),
            Some(json!({ "files": ["keep.txt", file], "folder": mixed })), &[])).await;
        assert!(!status.is_success());
        assert!(!mixed.exists() || fs::read_dir(&mixed).map_or(true, |mut dir| dir.next().is_none()));
        assert_eq!(fs::read(state.workspace.join(pid).join("exports").join("Previous.epub")).unwrap(), old.0);
        assert_eq!(fs::read(state.workspace.join(pid).join("exports").join("Previous.sha256")).unwrap(), old.1);
        assert_eq!(fs::read(state.workspace.join(pid).join("exports").join("keep.txt")).unwrap(), b"foreign export");
    }

    fn assert_no_staging(project_dir: &Path) {
        assert!(!fs::read_dir(project_dir).unwrap().filter_map(|e| e.ok())
            .any(|entry| entry.file_name().to_string_lossy().starts_with("epub-export-")));
    }

    #[tokio::test]
    async fn epub_pair_is_invisible_until_commit_cancel_rolls_back_and_success_downloads_verified_bytes() {
        let root = tempfile::tempdir().unwrap();
        let (state, app, pid, _paths) = setup_project(root.path(), "Fresh");
        let exports = state.workspace.join(&pid).join("exports");
        fs::create_dir_all(&exports).unwrap();
        let old = put_previous_pair(&exports);
        let copies = root.path().join("copies");
        fs::create_dir_all(&copies).unwrap();
        let file = "Fresh.epub";
        let manifest = "Fresh.sha256";

        for stage in ["before", "between", "before_commit"] {
            let gate = Gate::new(stage);
            let job = start_export_with_gate(&state, &app, &pid, &gate).await;
            assert_pair_hidden(&app, &state, &pid, file, manifest, &copies, &old).await;
            assert_eq!(state.jobs.cancel(&job).await.unwrap()["status"], "cancelling");
            gate.release();
            let done = wait_done(&state, &job, "cancelled").await;
            assert!(done.get("result").is_none());
            assert_pair_hidden(&app, &state, &pid, file, manifest, &copies, &old).await;
            assert!(!exports.join(file).exists() && !exports.join(manifest).exists());
            assert_no_staging(&state.workspace.join(&pid));
        }

        let (status, body) = json_call(&app, Method::POST, &format!("/projects/{pid}/export"), Some(json!({ "format": "epub" }))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let job = body["job_id"].as_str().unwrap();
        let done = wait_done(&state, job, "done").await;
        let result = &done["result"];
        let file = result["file"].as_str().unwrap();
        let manifest = result["manifest"].as_str().unwrap();
        assert!(file.ends_with(".epub") && manifest.ends_with(".sha256"));
        let (status, listed) = json_call(&app, Method::GET, &format!("/projects/{pid}/exports"), None).await;
        assert_eq!(status, StatusCode::OK);
        let names: Vec<_> = listed["files"].as_array().unwrap().iter().filter_map(|f| f["file"].as_str()).collect();
        assert!(names.contains(&file) && names.contains(&manifest));
        assert!(names.contains(&"Previous.epub"));
        assert!(names.contains(&"Previous.sha256") && names.contains(&"keep.txt"));

        let book_path = format!("/projects/{pid}/exports/{}", percent_encoding::utf8_percent_encode(file, percent_encoding::NON_ALPHANUMERIC));
        let (status, headers, downloaded) = call(&app, request(Method::GET, &book_path, None, &[])).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "application/epub+zip");
        let on_disk = fs::read(exports.join(file)).unwrap();
        assert_eq!(&downloaded[..], on_disk.as_slice());
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(on_disk.clone())).unwrap();
        let mut mimetype = String::new();
        archive.by_name("mimetype").unwrap().read_to_string(&mut mimetype).unwrap();
        assert_eq!(mimetype, "application/epub+zip");
        let mut opf = String::new();
        archive.by_name("OEBPS/package.opf").unwrap().read_to_string(&mut opf).unwrap();
        assert_eq!(roxmltree::Document::parse(&opf).unwrap().root_element().tag_name().name(), "package");
        let (status, _, ranged) = call(&app, request(Method::GET, &book_path, None, &[("range", "bytes=0-9")])).await;
        assert_eq!(status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(&ranged[..], &on_disk[..10]);

        let manifest_path = format!("/projects/{pid}/exports/{}", percent_encoding::utf8_percent_encode(manifest, percent_encoding::NON_ALPHANUMERIC));
        let (status, _, manifest_bytes) = call(&app, request(Method::GET, &manifest_path, None, &[])).await;
        assert_eq!(status, StatusCode::OK);
        let downloaded_manifest = String::from_utf8(manifest_bytes.to_vec()).unwrap();
        let sources = result["sources_file"].as_str().unwrap();
        let entries: Vec<_> = downloaded_manifest.lines().collect();
        assert_eq!(entries.len(), 2);
        let (sum, name) = entries[0].split_once("  ").unwrap();
        assert_eq!(name, file);
        let (report_sum, report_name) = entries[1].split_once("  ").unwrap();
        assert_eq!(report_name, sources);
        assert_eq!(crate::setup::sha256_file(&exports.join(sources), &|| false).unwrap().unwrap(), report_sum);
        let downloaded_copy = copies.join("downloaded.epub");
        fs::write(&downloaded_copy, &downloaded).unwrap();
        assert_eq!(crate::setup::sha256_file(&downloaded_copy, &|| false).unwrap().unwrap(), sum);

        for (source, target) in [(file, "saved.epub"), (sources, "saved.sources.json"), (manifest, "saved.sha256")] {
            let destination = copies.join(target);
            let (status, saved) = json_call(&app, Method::POST, &format!("/projects/{pid}/save-export"),
                Some(json!({ "file": source, "path": destination }))).await;
            assert_eq!(status, StatusCode::OK, "{saved}");
            assert_eq!(fs::read(&destination).unwrap(), fs::read(exports.join(source)).unwrap());
        }
        let folder = copies.join("both");
        fs::create_dir_all(&folder).unwrap();
        let (status, saved) = json_call(&app, Method::POST, &format!("/projects/{pid}/exports-to-folder"),
            Some(json!({ "files": [file, sources, manifest], "folder": folder }))).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(fs::read(folder.join(file)).unwrap(), on_disk);
        assert_eq!(fs::read(folder.join(sources)).unwrap(), fs::read(exports.join(sources)).unwrap());
        assert_eq!(fs::read(folder.join(manifest)).unwrap(), fs::read(exports.join(manifest)).unwrap());
        assert_eq!(fs::read(exports.join("Previous.epub")).unwrap(), old.0);
        assert_eq!(fs::read(exports.join("Previous.sha256")).unwrap(), old.1);
        assert_eq!(fs::read(exports.join("keep.txt")).unwrap(), b"foreign export");
        assert_no_staging(&state.workspace.join(&pid));

        let (status, _, _) = call(&app, request(Method::GET, &format!("/projects/other/exports/{file}"), None, &[])).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = json_call(&app, Method::POST, &format!("/projects/{pid}/save-export"),
            Some(json!({ "file": "../outside.epub", "path": copies.join("bad.epub") }))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn epub_second_write_failure_removes_only_its_first_file_and_preserves_foreign_and_previous_bytes() {
        let root = tempfile::tempdir().unwrap();
        let (state, app, pid, _) = setup_project(root.path(), "Broken");
        let exports = state.workspace.join(&pid).join("exports");
        fs::create_dir_all(&exports).unwrap();
        let old = put_previous_pair(&exports);
        let copies = root.path().join("copies");
        fs::create_dir_all(&copies).unwrap();
        let file = "Broken.epub";
        let manifest = "Broken.sha256";
        let gate = Gate::new("between");
        let job = start_export_with_gate(&state, &app, &pid, &gate).await;
        assert_pair_hidden(&app, &state, &pid, file, manifest, &copies, &old).await;
        let sentinel = b"foreign second-name file";
        fs::write(exports.join(manifest), sentinel).unwrap();
        gate.release();
        let done = wait_done(&state, &job, "error").await;
        assert!(done["error"].as_str().is_some());
        assert!(!exports.join(file).exists(), "our first file must be rolled back");
        assert_eq!(fs::read(exports.join(manifest)).unwrap(), sentinel);
        assert_eq!(fs::read(exports.join("Previous.epub")).unwrap(), old.0);
        assert_eq!(fs::read(exports.join("Previous.sha256")).unwrap(), old.1);
        assert_eq!(fs::read(exports.join("keep.txt")).unwrap(), b"foreign export");
        assert_no_staging(&state.workspace.join(&pid));
        let (status, listed) = json_call(&app, Method::GET, &format!("/projects/{pid}/exports"), None).await;
        assert_eq!(status, StatusCode::OK);
        let names: Vec<_> = listed["files"].as_array().unwrap().iter().filter_map(|f| f["file"].as_str()).collect();
        assert!(!names.contains(&file));
        assert!(names.contains(&manifest));
    }

    #[tokio::test]
    async fn epub_name_reservation_checks_the_second_name_too() {
        let root = tempfile::tempdir().unwrap();
        let (state, app, pid, _) = setup_project(root.path(), "Collision");
        let exports = state.workspace.join(&pid).join("exports");
        fs::create_dir_all(&exports).unwrap();
        let foreign = b"foreign collision only on the checksum name";
        fs::write(exports.join("Collision.sha256"), foreign).unwrap();
        let (status, body) = json_call(&app, Method::POST, &format!("/projects/{pid}/export"), Some(json!({ "format": "epub" }))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let done = wait_done(&state, body["job_id"].as_str().unwrap(), "done").await;
        assert_eq!(done["result"]["file"], "Collision (2).epub");
        assert_eq!(done["result"]["manifest"], "Collision (2).sha256");
        assert_eq!(fs::read(exports.join("Collision.sha256")).unwrap(), foreign);
        assert!(exports.join("Collision (2).epub").is_file());
        assert!(exports.join("Collision (2).sha256").is_file());
    }

    #[tokio::test]
    async fn audio_export_honors_scope_template_and_subfolder() {
        let root = tempfile::tempdir().unwrap();
        let (state, app, pid, _) = setup_project(root.path(), "Scoped");
        let project = crate::speech::load(&state.workspace, &pid).unwrap();
        let ids: Vec<_> = project.blocks().map(|block| block.id.clone()).collect();
        assert_eq!(ids.len(), 2);
        let (status, body) = json_call(
            &app,
            Method::POST,
            &format!("/projects/{pid}/export"),
            Some(json!({
                "format": "wav",
                "scope": {"kind": "blocks", "ids": [ids[1].clone(), ids[0].clone()]},
                "template": "{n} {project}",
                "subfolder": "Set/A"
            })),
        ).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let done = wait_done(&state, body["job_id"].as_str().unwrap(), "done").await;
        let output = &done["result"];
        let file = output["file"].as_str().unwrap();
        let parts = crate::speech::naming::resolve_export_id(file).unwrap();
        assert_eq!(parts[..2], ["Set".to_string(), "A".to_string()]);
        let mut exported = state.workspace.join(&pid).join("exports");
        for part in &parts {
            exported.push(part);
        }
        assert!(exported.is_file());
        for key in ["manifest", "recipe", "table", "subtitles", "timings", "player"] {
            let id = output[key].as_str().unwrap_or_else(|| panic!("missing {key}: {output}"));
            let parts = crate::speech::naming::resolve_export_id(id).unwrap();
            assert_eq!(parts[..2], ["Set".to_string(), "A".to_string()], "{key}");
        }
        let marks = output["marks"].as_array().unwrap();
        assert_eq!(marks.len(), 2);
        assert_eq!(marks[0]["block"], ids[0]);
        assert_eq!(marks[1]["block"], ids[1]);
    }
}
