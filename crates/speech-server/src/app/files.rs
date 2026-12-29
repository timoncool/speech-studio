use crate::platform::process_group;
use axum::{response::Response, Json};
use serde_json::{json, Value};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;
use std::process::Command;

#[cfg(test)]
mod tests;

use axum::{body::Body, http::{header, Request, StatusCode}, response::IntoResponse};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const CHANGED: StatusCode = StatusCode::PRECONDITION_FAILED;
const MISSING: StatusCode = StatusCode::NOT_FOUND;

#[derive(PartialEq, Eq)]
struct Version {
    path: PathBuf,
    len: u64,
    modified: std::time::SystemTime,
    identity: [u64; 4],
}

#[cfg(unix)]
fn identity(file: &File) -> io::Result<[u64; 4]> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    Ok([m.dev(), m.ino(), m.ctime() as u64, m.ctime_nsec() as u64])
}

#[cfg(windows)]
fn identity(file: &File) -> io::Result<[u64; 4]> {
    use std::os::windows::io::AsRawHandle;
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(handle: *mut c_void, class: i32, data: *mut c_void, size: u32) -> i32;
    }
    let query = |class, words: &mut [u64]| {
        // FILE_BASIC_INFO and FILE_ID_INFO are 8-byte aligned. ChangeTime, unlike
        // LastWriteTime, changes even when a writer restores the old timestamp.
        let ok = unsafe {
            GetFileInformationByHandleEx(file.as_raw_handle(), class, words.as_mut_ptr().cast(),
                std::mem::size_of_val(words) as u32)
        };
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    };
    let mut basic = [0; 5];
    let mut id = [0; 4];
    query(0, &mut basic)?;
    query(18, &mut id[..3])?;
    id[3] = basic[3];
    Ok(id)
}

impl Version {
    fn open(path: &Path) -> Result<(Self, File), StatusCode> {
        if !path.symlink_metadata().map_err(|_| MISSING)?.is_file() {
            return Err(MISSING);
        }
        let mut options = File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1 | 4);
        }
        let file = options.open(path).map_err(|_| MISSING)?;
        let meta = file.metadata().map_err(|_| MISSING)?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(MISSING);
        }
        Ok((Self {
            path: path.to_owned(), len: meta.len(), modified: meta.modified().map_err(|_| CHANGED)?,
            identity: identity(&file).map_err(|_| CHANGED)?,
        }, file))
    }

    fn verify(&self) -> Result<(), StatusCode> {
        if Self::open(&self.path)?.0 != *self {
            return Err(CHANGED);
        }
        Ok(())
    }
}

struct Frozen {
    version: Version,
    tag: String,
    bytes: Mutex<File>,
}

impl Frozen {
    fn read(path: &Path) -> Result<Arc<Self>, StatusCode> {
        use sha2::{Digest, Sha256};
        use std::collections::VecDeque;
        static CACHE: Mutex<VecDeque<Arc<Frozen>>> = Mutex::new(VecDeque::new());
        let (version, mut input) = Version::open(path)?;
        let internal = StatusCode::INTERNAL_SERVER_ERROR;
        if let Some(hit) = CACHE.lock().map_err(|_| internal)?.iter().find(|f| f.version == version) {
            return Ok(hit.clone());
        }
        let mut bytes = tempfile::tempfile().map_err(|_| internal)?;
        let mut hash = Sha256::new();
        let mut buf = vec![0; 128 * 1024];
        let mut left = version.len;
        while left > 0 {
            let n = left.min(buf.len() as u64) as usize;
            input.read_exact(&mut buf[..n]).map_err(|_| CHANGED)?;
            hash.update(&buf[..n]);
            bytes.write_all(&buf[..n]).map_err(|_| internal)?;
            left -= n as u64;
        }
        version.verify()?;
        let hex = hash.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>();
        let frozen = Arc::new(Self { version, tag: format!("\"{hex}\""), bytes: Mutex::new(bytes) });
        let mut cache = CACHE.lock().map_err(|_| internal)?;
        cache.retain(|old| old.version.path != path);
        cache.push_front(frozen.clone());
        cache.truncate(6);
        Ok(frozen)
    }

    fn chunk(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        let mut file = self.bytes.lock().map_err(|_| io::Error::other("snapshot lock"))?;
        file.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0; size];
        file.read_exact(&mut buf)?;
        Ok(buf)
    }
}

type Selection = (PathBuf, PathBuf);

#[derive(Clone)]
pub(crate) struct SourceNote {
    revision: u64,
    source: Arc<Frozen>,
    selected: Arc<Version>,
    resolve: Arc<dyn Fn() -> Result<Selection, StatusCode> + Send + Sync>,
}

#[cfg(test)]
tokio::task_local! {
    static BEFORE_NOTE_CHECK: Arc<dyn Fn() + Send + Sync>;
}

impl SourceNote {
    #[cfg(test)]
    pub(crate) async fn during_request<F: std::future::Future>(change: impl Fn() + Send + Sync + 'static, request: F) -> F::Output {
        BEFORE_NOTE_CHECK.scope(Arc::new(change), request).await
    }

    pub(crate) async fn prepare(
        uri: &axum::http::Uri, root: PathBuf,
        select: impl Fn(u64, bool) -> Result<Selection, StatusCode> + Send + Sync + 'static,
    ) -> Result<Option<Self>, StatusCode> {
        let axum::extract::Query(fields) = axum::extract::Query::<Vec<(String, String)>>::try_from_uri(uri)
            .map_err(|_| StatusCode::BAD_REQUEST)?;
        if !fields.iter().any(|(k, v)| k == "source_note" && v == "1") {
            return Ok(None);
        }
        let single = |name: &str| {
            let mut values = fields.iter().filter(|(k, _)| k == name).map(|(_, v)| v.as_str());
            let value = values.next();
            if values.next().is_some() { Err(StatusCode::BAD_REQUEST) } else { Ok(value) }
        };
        single("source_note")?;
        let revision = single("note_rev")?.and_then(|s| super::revisions::parse_revision(s.as_bytes()))
            .ok_or(StatusCode::BAD_REQUEST)?;
        let original = match single("note_original")? {
            None | Some("0") => false,
            Some("1") => true,
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        tokio::task::spawn_blocking(move || {
            let resolve = move || {
                let paths = select(revision, original)?;
                let base = root.canonicalize().map_err(|_| MISSING)?;
                for path in [&paths.0, &paths.1] {
                    let relative = path.strip_prefix(&root).map_err(|_| MISSING)?;
                    if path.canonicalize().map_err(|_| MISSING)? != base.join(relative) {
                        return Err(MISSING);
                    }
                }
                Ok(paths)
            };
            let (path, selected) = resolve()?;
            let selected = Arc::new(Version::open(&selected)?.0);
            let source = Frozen::read(&path)?;
            Ok(Some(Self { revision, source, selected, resolve: Arc::new(resolve) }))
        }).await.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    }

    pub(crate) fn tag(&self) -> &str {
        &self.source.tag
    }

    pub(crate) fn decoder_input(&self) -> io::Result<tempfile::NamedTempFile> {
        let mut input = tempfile::NamedTempFile::new()?;
        let mut offset = 0;
        while offset < self.source.version.len {
            let size = (self.source.version.len - offset).min(128 * 1024) as usize;
            input.write_all(&self.source.chunk(offset, size)?)?;
            offset += size as u64;
        }
        Ok(input)
    }

    pub(crate) fn verify(&self) -> Result<(), StatusCode> {
        let (source, selected) = (self.resolve)()?;
        if source != self.source.version.path || selected != self.selected.path {
            return Err(CHANGED);
        }
        self.selected.verify()?;
        self.source.version.verify()
    }

    pub(crate) async fn serve(self, req: Request<Body>, rendered: Option<PathBuf>) -> Response {
        #[cfg(test)]
        let change = BEFORE_NOTE_CHECK.try_with(Arc::clone).ok();
        let checked = tokio::task::spawn_blocking(move || {
            let path = rendered.as_ref().unwrap_or(&self.selected.path);
            let audio = if path == &self.source.version.path {
                self.source.clone()
            } else {
                if rendered.is_some() {
                    let parent = self.source.version.path.parent().ok_or(MISSING)?;
                    let expected = parent.canonicalize().map_err(|_| MISSING)?.join(".fx").join(path.file_name().ok_or(MISSING)?);
                    if path.canonicalize().map_err(|_| MISSING)? != expected {
                        return Err(MISSING);
                    }
                }
                Frozen::read(path)?
            };
            if path == &self.selected.path && audio.version != *self.selected {
                return Err(CHANGED);
            }
            for (name, tag) in [("if-match", &audio.tag), ("x-source-if-match", &self.source.tag)] {
                let mut values = req.headers().get_all(name).iter();
                if values.next().is_some_and(|v| v.as_bytes() != tag.as_bytes()) || values.next().is_some() {
                    return Err(CHANGED);
                }
            }
            #[cfg(test)]
            if let Some(change) = change { change(); }
            self.verify()?;
            audio.version.verify()?;
            Ok(self.response(req, audio))
        }).await;
        match checked {
            Ok(Ok(response)) => response,
            Ok(Err(status)) => status.into_response(),
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }

    fn response(&self, req: Request<Body>, audio: Arc<Frozen>) -> Response {
        let len = audio.version.len;
        let range = |value: &axum::http::HeaderValue| {
            let (a, b) = value.to_str().ok()?.strip_prefix("bytes=")?.split_once('-')?;
            let number = |s: &str| s.bytes().all(|c| c.is_ascii_digit()).then(|| s.parse::<u64>().ok()).flatten();
            if a.is_empty() {
                let suffix = number(b)?;
                return (suffix > 0).then_some((len.saturating_sub(suffix), len));
            }
            let start = number(a)?;
            let end = if b.is_empty() { len } else { number(b)?.saturating_add(1).min(len) };
            (start < end).then_some((start, end))
        };
        let mut reply = Response::builder()
            .header("x-project-rev", self.revision)
            .header("x-source-etag", &self.source.tag)
            .header(header::ETAG, &audio.tag)
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::ACCEPT_RANGES, "bytes");
        let mut ranges = req.headers().get_all(header::RANGE).iter();
        let (mut offset, end) = match ranges.next() {
            Some(value) if req.headers().get(header::IF_RANGE).is_none_or(|v| v.as_bytes() == audio.tag.as_bytes()) => {
                let Some((start, end)) = range(value).filter(|_| ranges.next().is_none()) else {
                    return reply.status(416).header(header::CONTENT_RANGE, format!("bytes */{len}")).body(Body::empty()).unwrap();
                };
                reply = reply.status(206).header(header::CONTENT_RANGE, format!("bytes {start}-{}/{len}", end - 1));
                (start, end)
            }
            _ => (0, len),
        };
        reply = reply.header(header::CONTENT_LENGTH, end - offset)
            .header(header::CONTENT_TYPE, mime_guess::from_path(&audio.version.path).first_or_octet_stream().as_ref());
        let stream = async_stream::stream! {
            while offset < end {
                let size = (end - offset).min(128 * 1024) as usize;
                let snapshot = audio.clone();
                let chunk = tokio::task::spawn_blocking(move || snapshot.chunk(offset, size))
                    .await.map_err(io::Error::other).and_then(|result| result);
                let failed = chunk.is_err();
                yield chunk;
                if failed { break; }
                offset += size as u64;
            }
        };
        reply.body(Body::from_stream(stream)).unwrap()
    }
}

/// Открыть каталог в проводнике (без выделения файла).
pub(crate) fn open_folder(dir: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    let cmd = "explorer.exe";
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let cmd = "xdg-open";
    dub_core::proc::host_command(cmd).arg(dir).spawn().map(|_| ())
}

/// POST /pick-folder — нативный диалог выбора папки (rfd). Возвращает {dir} или {dir:null} при отмене.
/// Для batch-экспорта: юзер выбирает ОДНУ папку назначения, дальше save-output кладёт туда все файлы.
pub(super) async fn pick_folder() -> Json<Value> {
    let dir = tokio::task::spawn_blocking(|| rfd::FileDialog::new().set_title(t!("export-pick-folder")).pick_folder())
        .await
        .ok()
        .flatten();
    Json(json!({ "dir": dir.map(|d| d.to_string_lossy().into_owned()) }))
}

fn explorer_path(path: &OsStr) -> OsString {
    let Some(rest) = path.as_encoded_bytes().strip_prefix(br"\\?\") else {
        return path.to_owned();
    };
    let (mut plain, suffix) = if rest.get(..4).is_some_and(|s| s.eq_ignore_ascii_case(br"UNC\")) {
        (OsString::from(r"\\"), &rest[4..])
    } else {
        (OsString::new(), rest)
    };
    // SAFETY: the suffix is from this OsStr, split immediately after an ASCII backslash.
    plain.push(unsafe { OsStr::from_encoded_bytes_unchecked(suffix) });
    plain
}

fn reveal_command(os: &str, path: &Path) -> io::Result<Command> {
    match os {
        "windows" => {
            let mut command = Command::new("explorer.exe");
            process_group::detach_from_group(&mut command).arg("/select,").arg(explorer_path(path.as_os_str()));
            Ok(command)
        }
        "macos" => {
            let mut command = dub_core::proc::host_command("open");
            command.arg("-R").arg(path);
            Ok(command)
        }
        _ => {
            let parent = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing parent directory"))?;
            let mut command = dub_core::proc::host_command("xdg-open");
            command.arg(parent);
            Ok(command)
        }
    }
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static REVEAL_SPAWN: std::sync::Arc<dyn Fn(Command) -> io::Result<()> + Send + Sync>;
}

pub(crate) fn file_revealer() -> impl FnOnce(&Path) -> io::Result<()> {
    #[cfg(test)]
    let spawn = REVEAL_SPAWN.with(Clone::clone);
    #[cfg(not(test))]
    let spawn = |mut command: Command| command.spawn().map(|_| ());
    move |path| spawn(reveal_command(std::env::consts::OS, path)?)
}

pub(crate) fn reveal_in_explorer(path: String) {
    let reveal = file_revealer();
    tokio::task::spawn_blocking(move || {
        if let Err(error) = reveal(Path::new(&path)) {
            tracing::warn!("Could not reveal report: {error}");
        }
    });
}

#[cfg(test)]
mod reveal_tests {
    use super::*;

    #[test]
    fn explorer_selects_drive_and_unc_paths() {
        for (input, plain) in [
            (r"C:\My exports", r"C:\My exports"),
            (r"\\?\C:\My exports", r"C:\My exports"),
            (r"\\server\share\exports", r"\\server\share\exports"),
            (r"\\?\UNC\server\share\exports", r"\\server\share\exports"),
        ] {
            let path = format!(r"{input}\Диктор 2, Intro.part.wav");
            let expected = format!(r"{plain}\Диктор 2, Intro.part.wav");
            let command = reveal_command("windows", Path::new(&path)).unwrap();
            assert_eq!(command.get_program(), "explorer.exe");
            assert_eq!(command.get_args().collect::<Vec<_>>(), ["/select,", expected.as_str()]);
        }
    }

    #[test]
    fn finder_reveals_file_and_linux_opens_directory() {
        let path = Path::new("/tmp/My exports/Диктор 2, Intro.part.wav");
        let finder = reveal_command("macos", path).unwrap();
        assert_eq!(finder.get_program(), "open");
        assert_eq!(finder.get_args().collect::<Vec<_>>(), [OsStr::new("-R"), path.as_os_str()]);
        let linux = reveal_command("linux", path).unwrap();
        assert_eq!(linux.get_program(), "xdg-open");
        assert_eq!(linux.get_args().collect::<Vec<_>>(), ["/tmp/My exports"]);
    }
}

/// Отдать файл с поддержкой Range (для <video> seek). Используем tower-http ServeFile — он
/// корректно обрабатывает Range/If-Range/Content-Range. dl -> Content-Disposition attachment.
pub(crate) async fn serve_file_range(path: &Path, req: axum::http::Request<axum::body::Body>, download_name: Option<String>) -> Response {
    use tower::ServiceExt;
    use tower_http::services::ServeFile;
    let svc = ServeFile::new(path);
    // `ServeFile::oneshot` answers a file or a 404 itself: its error type is `Infallible`, so there is nothing to map.
    let mut resp = match svc.oneshot(req).await {
        Ok(resp) => resp,
        Err(never) => match never {},
    };
    if let Some(name) = download_name {
        // RFC 6266: filename — ASCII для старых клиентов, filename* — настоящее имя в UTF-8.
        let ascii: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let utf8 = percent_encoding::utf8_percent_encode(&name, percent_encoding::NON_ALPHANUMERIC);
        if let Ok(v) = axum::http::HeaderValue::from_str(&format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{utf8}")) {
            resp.headers_mut().insert(axum::http::header::CONTENT_DISPOSITION, v);
        }
    }
    resp.map(axum::body::Body::new)
}
