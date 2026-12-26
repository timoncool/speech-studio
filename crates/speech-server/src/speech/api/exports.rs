use super::{
    jobs, joined, json, paths, refuse, safe_file, sp, speech_jobs,
    AppState, AxPath, IntoResponse, Json, Path, Response, State, StatusCode, Value,
};
use crate::speech::jobs::ExportOpts;
use std::path::PathBuf;
use axum::http::HeaderMap;
use crate::app::agent::by_agent;

mod save_safety;
use save_safety::Destination;

#[cfg(test)]
mod save_safety_tests;

/// POST /projects/{pid}/export {format, chapter?, per_block?, part_minutes?, per_chapter?, stems?, allow_duration?, sample_rate?, bits?, kbps?} —
/// файл экспорта задачей.
pub async fn export(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    if let Err(e) = crate::speech::load(&st.workspace, &pid) {
        return refuse(StatusCode::NOT_FOUND, "no_project", e);
    }
    let opts = ExportOpts {
        format: body.get("format").and_then(Value::as_str).unwrap_or("wav").to_string(),
        chapter: body.get("chapter").and_then(Value::as_str).map(str::to_string),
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
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        speech_jobs::export(&p, &pid2, &opts, &cb)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Export, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

// Keep the checked file pinned against replacement through the subsequent open.
async fn check_export(st: &AppState, pid: &str, file: &str, headers: &HeaderMap) -> Result<Option<std::fs::File>, Response> {
    if !by_agent(headers) {
        return Ok(None);
    }
    let denied = || refuse(StatusCode::FORBIDDEN, "private_export", "not a verified agent package or a render");
    if !sp::is_pid(pid) || !safe_file(file) || !save_safety::valid_part(file) {
        return Err(denied());
    }
    let workspace = st.workspace.clone();
    let pid = pid.to_owned();
    let name = file.to_owned();
    joined(tokio::task::spawn_blocking(move || {
        let mut pin = None;
        let checked = reveal_export(&workspace, &pid, &name, |path| {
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
    if !sp::is_pid(&pid) || !safe_file(&file) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", file);
    }
    let path = st.workspace.join(&pid).join("exports").join(&file);
    if !path.is_file() {
        return refuse(StatusCode::NOT_FOUND, "no_file", file);
    }
    crate::app::serve_file_range(&path, req, Some(file)).await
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
    save_safety::publish(st.workspace.clone(), pid, vec![file], Destination::Path(target.into())).await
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

fn export_path(st: &AppState, pid: &str, file: &str) -> Option<std::path::PathBuf> {
    (sp::is_pid(pid) && safe_file(file)).then(|| st.workspace.join(pid).join("exports").join(file)).filter(|p| p.is_file())
}

/// GET /projects/{pid}/exports — файлы экспорта проекта: имя, размер, время; новые сверху.
pub async fn exports_list(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", pid);
    }
    let dir = st.workspace.join(&pid).join("exports");
    let mut files: Vec<Value> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().is_file())
                .filter_map(|e| {
                    let meta = e.metadata().ok()?;
                    let mtime = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
                    Some(json!({ "file": e.file_name().to_string_lossy(), "bytes": meta.len(), "mtime": mtime }))
                })
                .collect()
        })
        .unwrap_or_default();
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
            let Ok(listing) = std::fs::read_dir(&exports) else { continue };
            // only the project's kind and name are needed: a book's whole project is not parsed for them
            #[derive(serde::Deserialize)]
            struct Head {
                kind: String,
                #[serde(default)]
                name: String,
            }
            let Some(project) = std::fs::read(crate::speech::project_path(&workspace, &pid)).ok().and_then(|b| serde_json::from_slice::<Head>(&b).ok()).filter(|h| h.kind == sp::KIND) else { continue };
            for file in listing.flatten() {
                let path = file.path();
                let Some(ext) = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase) else { continue };
                if !path.is_file() || !crate::audio::media::EXPORT_FORMATS.contains(&ext.as_str()) {
                    continue;
                }
                let Ok(meta) = file.metadata() else { continue };
                let mtime = meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
                let name = file.file_name().to_string_lossy().into_owned();
                let recipe = path.with_file_name(format!("{name}.recipe.json"));
                out.push(json!({
                    "pid": pid, "project": project.name, "file": name, "bytes": meta.len(), "mtime": mtime,
                    "recipe": recipe.is_file().then(|| recipe.file_name().map(|n| n.to_string_lossy().into_owned())).flatten(),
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
    file: &str,
    reveal: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Option<std::io::Result<()>> {
    let workspace = std::path::absolute(workspace).ok()?;
    let project = workspace.join(pid);
    let exports = project.join("exports");
    let path = exports.join(file);
    #[cfg(windows)]
    let mut pins = Vec::new();
    for (entry, directory) in [(&workspace, true), (&project, true), (&exports, true), (&path, false)] {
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
                .open(entry).ok()?;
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
    let expected = workspace.canonicalize().ok()?.join(pid).join("exports").join(file);
    let actual = path.canonicalize().ok()?;
    (actual == expected).then(|| reveal(&actual))
}

/// POST /projects/{pid}/exports/{file}/reveal — показать файл в проводнике.
pub async fn export_reveal(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>, headers: HeaderMap) -> Response {
    let _pin = match check_export(&st, &pid, &file, &headers).await {
        Ok(pin) => pin,
        Err(response) => return response,
    };
    if !sp::is_pid(&pid) || !safe_file(&file) || !save_safety::valid_part(&file) {
        return refuse(StatusCode::NOT_FOUND, "no_file", file);
    }
    let reveal = crate::app::file_revealer();
    let name = file.clone();
    let result = tokio::task::spawn_blocking(move || reveal_export(&st.workspace, &pid, &name, reveal)).await;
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
}

/// POST /projects/{pid}/exports/{file}/save-as — системный диалог «Сохранить как» и копия туда; отмена — `{path: null}`.
pub async fn export_save_as(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>, headers: HeaderMap) -> Response {
    let _pin = match check_export(&st, &pid, &file, &headers).await {
        Ok(pin) => pin,
        Err(response) => return response,
    };
    if !save_safety::valid_part(&file) || export_path(&st, &pid, &file).is_none() {
        return refuse(StatusCode::NOT_FOUND, "no_file", file);
    }
    match choose(Some(file.clone())).await {
        Ok(Some(dst)) => save_safety::publish(st.workspace.clone(), pid, vec![file], Destination::File(dst)).await,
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
        match check_export(&st, &pid, file, &headers).await {
            Ok(Some(pin)) => pins.push(pin),
            Ok(None) => {}
            Err(response) => return response,
        }
        files.push(file.to_owned());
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
