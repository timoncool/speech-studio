use super::{
    jobs, joined, json, paths, refuse, safe_file, sp, speech_jobs,
    AppState, AxPath, IntoResponse, Json, Path, Response, State, StatusCode, Value,
};
use crate::speech::jobs::{ExportOpts, ExportRequest};
use std::path::PathBuf;
use axum::http::HeaderMap;
use crate::app::agent::by_agent;

mod save_safety;
use save_safety::Destination;

#[cfg(test)]
mod save_safety_tests;

fn optional_text(body: &Value, field: &str) -> Result<Option<String>, String> {
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(format!("{field} must be a string")),
    }
}

/// POST /projects/{pid}/export {format, chapter?, per_block?, part_minutes?, per_chapter?, stems?, allow_duration?, sample_rate?, bits?, kbps?} —
/// файл экспорта задачей.
pub async fn export(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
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
    let opts = ExportOpts {
        format: body.get("format").and_then(Value::as_str).unwrap_or("wav").to_string(),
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
    };
    if !crate::audio::media::EXPORT_FORMATS.contains(&opts.format.as_str()) {
        return refuse(StatusCode::BAD_REQUEST, "bad_format", t!("media-bad-format", format = opts.format.clone()));
    }
    if let Err(e) = opts.quality.check(&opts.format) {
        return refuse(StatusCode::BAD_REQUEST, "bad_quality", e);
    }
    let request = ExportRequest { scope, template, subfolder };
    if let Err(e) = speech_jobs::validate_export_request(&project, &opts, &request) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", e);
    }
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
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

// Keep the checked file pinned against replacement through the subsequent open.
async fn check_export(st: &AppState, pid: &str, file: &str, headers: &HeaderMap) -> Result<Option<std::fs::File>, Response> {
    if !by_agent(headers) {
        return Ok(None);
    }
    let denied = || refuse(StatusCode::FORBIDDEN, "private_export", "not a verified agent package or a render");
    if !sp::is_pid(pid) {
        return Err(denied());
    }
    let parts = resolve_export_parts(file).map_err(|_| denied())?;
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
            } else if crate::audio::media::EXPORT_FORMATS.contains(&ext.as_str()) {
                let mut signature = [0; 2];
                file.read_exact(&mut signature)?;
                &signature != b"PK"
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
    crate::app::serve_file_range(&path, req, Some(download)).await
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

async fn choose(name: Option<String>) -> Result<Option<PathBuf>, Response> {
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
    let dir = st.workspace.join(&pid).join("exports");
    let mut files: Vec<Value> = export_files(&dir).into_iter().filter_map(|(parts, path)| {
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || is_reparse_point(&meta) {
            return None;
        }
        let mtime = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        let id = crate::speech::naming::export_id(&parts).ok()?;
        Some(json!({ "file": id, "bytes": meta.len(), "mtime": mtime }))
    }).collect();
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
        out
    })
    .await);
    match res {
        Ok(v) => Json(json!({ "renders": v })).into_response(),
        Err(r) => r,
    }
}

fn reveal_export(
    workspace: &Path,
    pid: &str,
    parts: &[String],
    reveal: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Option<std::io::Result<()>> {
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

    const FILE: &str = "Диктор 2, Intro.part.wav";

    struct Studio {
        root: tempfile::TempDir,
        exports: PathBuf,
        router: axum::Router,
        calls: Arc<AtomicUsize>,
    }

    impl Studio {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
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
        let path = studio.exports.join(FILE);
        let (status, body) = studio.reveal("book1", FILE, move |command| {
            let args = command.get_args().collect::<Vec<_>>();
            #[cfg(windows)]
            {
                assert_eq!(command.get_program(), "explorer.exe");
                assert_eq!(args, [std::ffi::OsStr::new("/select,"), path.as_os_str()]);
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

        let (status, reply) = studio.reveal("book1", &nested_id, |_| Ok(())).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(studio.calls.load(Ordering::SeqCst), 1);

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
            json!({"format": "wav", "scope": {"kind": "blocks", "ids": ["unknown"]}}),
            json!({"format": "wav", "chapter": 42}),
            json!({"format": "wav", "subfolder": "../outside"}),
            json!({"format": "wav", "template": "{speaker}"}),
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
