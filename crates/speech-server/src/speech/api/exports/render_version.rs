use super::{check_export, joined, refuse, resolve_export_parts, reveal_export, sp, AppState};
use axum::{
    body::{Body, Bytes},
    extract::Query,
    http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

const BLOCK: usize = 256 * 1024;
const REVISION: &str = "x-speech-render-revision";

fn invalid() -> Response {
    refuse(StatusCode::BAD_REQUEST, "bad_request", "invalid render request")
}

fn changed() -> Response {
    refuse(StatusCode::CONFLICT, "render_changed", "audio export changed")
}

fn unavailable(error: io::Error) -> Response {
    if error.kind() == io::ErrorKind::NotFound {
        return refuse(StatusCode::NOT_FOUND, "no_file", "audio export missing");
    }
    tracing::warn!("render read: {error}");
    refuse(StatusCode::SERVICE_UNAVAILABLE, "render_unavailable", "cannot verify audio export")
}

pub(super) async fn request(
    st: &AppState, pid: &str, file: &str, uri: &Uri, method: &Method, headers: &HeaderMap,
) -> Option<Response> {
    uri.query()?;
    let query = Query::<Vec<(String, String)>>::try_from_uri(uri);
    let mut response = match query {
        Ok(Query(params)) if !params.iter().any(|(key, _)| key.starts_with("render_") || key == "path") => return None,
        Ok(Query(params)) if params.len() == 1 && sp::is_pid(pid) => {
            let (key, value) = &params[0];
            let head = method == Method::HEAD;
            match key.as_str() {
                "render_probe" if head && value == "1" => serve(st, pid, file, headers, true, None).await,
                "render_rev" if value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) => {
                    serve(st, pid, file, headers, head, Some(value)).await
                }
                _ => invalid(),
            }
        }
        _ => invalid(),
    };
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Some(response)
}

#[derive(PartialEq)]
struct Stamp {
    id: (u64, u64),
    change: (i64, i64),
    length: u64,
}

#[cfg(windows)]
fn stamp(file: &File) -> io::Result<Stamp> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FILE_ATTRIBUTE_REPARSE_POINT,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut basic = FILE_BASIC_INFO::default();
    let handle = file.as_raw_handle();
    // SAFETY: both output buffers match their information classes and the file stays open.
    unsafe {
        if GetFileInformationByHandle(handle, &mut info) == 0
            || GetFileInformationByHandleEx(handle, FileBasicInfo, (&mut basic as *mut FILE_BASIC_INFO).cast(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    if info.nNumberOfLinks != 1 || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("not a private regular file"));
    }
    Ok(Stamp {
        id: (info.dwVolumeSerialNumber.into(), (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow)),
        change: (basic.ChangeTime, basic.LastWriteTime),
        length: file.metadata()?.len(),
    })
}

#[cfg(unix)]
fn stamp(file: &File) -> io::Result<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::Error::other("not a private regular file"));
    }
    Ok(Stamp {
        id: (meta.dev(), meta.ino()),
        change: (meta.ctime(), meta.ctime_nsec()),
        length: meta.len(),
    })
}

struct Index {
    path: PathBuf,
    stamp: Stamp,
    revision: String,
    blocks: Vec<blake3::Hash>,
}

// Only recent selections; no audio or handles survive a response. A stamp can
// invalidate a cache hit but never authorizes sending unchecked bytes.
static RECENT: Mutex<VecDeque<Arc<Index>>> = Mutex::new(VecDeque::new());

#[cfg(test)]
tokio::task_local! {
    pub(super) static SCANS: Arc<std::sync::atomic::AtomicUsize>;
}

fn index(
    file: &mut File, path: &Path, pid: &str, name: &str, head: bool, active: Weak<()>,
    #[cfg(test)] scans: Option<Arc<std::sync::atomic::AtomicUsize>>,
) -> io::Result<Arc<Index>> {
    let before = stamp(file)?;
    if !head {
        let recent = RECENT.lock().map_err(|_| io::Error::other("render index poisoned"))?;
        if let Some(hit) = recent.iter().find(|item| item.path == path && item.stamp == before) {
            return Ok(hit.clone());
        }
    }
    #[cfg(test)]
    if let Some(scans) = scans {
        scans.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let mut blocks = Vec::new();
    let count = before.length.div_ceil(BLOCK as u64);
    if count > 262144 {
        return Err(io::Error::other("render exceeds the 64 GiB index limit"));
    }
    blocks.try_reserve_exact(count as usize).map_err(io::Error::other)?;
    let mut hash = blake3::Hasher::new();
    hash.update(pid.as_bytes()).update(&[0]).update(name.as_bytes()).update(&[0]);
    let mut buffer = vec![0; BLOCK];
    let mut remaining = before.length;
    while remaining > 0 {
        if active.strong_count() == 0 {
            return Err(io::Error::other("render request cancelled"));
        }
        let size = remaining.min(BLOCK as u64) as usize;
        file.read_exact(&mut buffer[..size])?;
        let digest = blake3::hash(&buffer[..size]);
        blocks.push(digest);
        hash.update(digest.as_bytes());
        remaining -= size as u64;
    }
    if stamp(file)? != before {
        return Err(io::Error::other("render modified during verification"));
    }
    let item = Arc::new(Index {
        path: path.to_owned(), stamp: before, revision: hash.finalize().to_hex().to_string(), blocks,
    });
    let mut recent = RECENT.lock().map_err(|_| io::Error::other("render index poisoned"))?;
    recent.retain(|old| old.path != path);
    recent.truncate(15);
    recent.push_front(item.clone());
    Ok(item)
}

fn range(headers: &HeaderMap, length: u64) -> Option<(u64, u64)> {
    let mut values = headers.get_all(header::RANGE).iter();
    let (first, last) = values.next()?.to_str().ok()?.strip_prefix("bytes=")?.split_once('-')?;
    if values.next().is_some() || !first.bytes().chain(last.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (start, end) = if first.is_empty() {
        (length.saturating_sub(last.parse().ok()?), length)
    } else {
        let end = if last.is_empty() { length } else { last.parse::<u64>().ok()?.saturating_add(1).min(length) };
        (first.parse().ok()?, end)
    };
    (start < end).then_some((start, end))
}

struct Playback {
    file: File,
    index: Arc<Index>,
    position: u64,
    end: u64,
}

impl Playback {
    fn next_block(&mut self) -> io::Result<Bytes> {
        let number = (self.position / BLOCK as u64) as usize;
        let offset = number as u64 * BLOCK as u64;
        let mut data = vec![0; (self.index.stamp.length - offset).min(BLOCK as u64) as usize];
        self.file.read_exact(&mut data)?;
        if blake3::hash(&data) != self.index.blocks[number] {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "render changed"));
        }
        let start = (self.position - offset) as usize;
        self.position = self.end.min(offset + data.len() as u64);
        Ok(Bytes::from(data).slice(start..(self.position - offset) as usize))
    }

    fn body(mut self) -> io::Result<Body> {
        self.file.seek(SeekFrom::Start(self.position / BLOCK as u64 * BLOCK as u64))?;
        let first = self.next_block()?;
        use futures_util::stream::{self, StreamExt};
        let rest = stream::try_unfold(self, |mut playback| async move {
            if playback.position == playback.end {
                return Ok::<_, io::Error>(None);
            }
            tokio::task::spawn_blocking(move || {
                let chunk = playback.next_block()?;
                Ok(Some((chunk, playback)))
            }).await.map_err(io::Error::other)?
        });
        Ok(Body::from_stream(stream::once(async move { Ok(first) }).chain(rest)))
    }
}

async fn serve(
    st: &AppState, pid: &str, name: &str, headers: &HeaderMap, head: bool, expected: Option<&str>,
) -> Response {
    let Ok(parts) = resolve_export_parts(name) else { return invalid() };
    let Some(base) = parts.last() else { return invalid() };
    let Some(ext) = Path::new(base).extension().and_then(|ext| ext.to_str()).map(str::to_ascii_lowercase) else {
        return invalid();
    };
    if !crate::audio::media::EXPORT_FORMATS.contains(&ext.as_str()) {
        return invalid();
    }
    let mime = match ext.as_str() {
        "m4a" | "m4b" => HeaderValue::from_static("audio/mp4"),
        "ogg" => HeaderValue::from_static("audio/ogg"),
        _ => mime_guess::from_ext(&ext).first_or_octet_stream().as_ref().parse().unwrap(),
    };
    let pin = match check_export(st, pid, name, headers).await {
        Ok(pin) => pin,
        Err(response) => return response,
    };
    let workspace = st.workspace.clone();
    let pid = pid.to_owned();
    let name = name.to_owned();
    let headers = headers.clone();
    let expected = expected.map(str::to_owned);
    let active = Arc::new(());
    let cancel = Arc::downgrade(&active);
    #[cfg(test)]
    let scans = SCANS.try_with(Clone::clone).ok();
    let task = tokio::task::spawn_blocking(move || {
        let checked = reveal_export(&workspace, &pid, &parts, |path| {
            if let Some(pin) = pin {
                return Ok(pin);
            }
            let mut options = File::options();
            options.read(true);
            #[cfg(windows)]
            std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ);
            let file = options.open(path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let opened = file.metadata()?;
                let current = path.symlink_metadata()?;
                if !current.is_file() || opened.dev() != current.dev() || opened.ino() != current.ino()
                    || path.canonicalize()? != path
                {
                    return Err(io::Error::other("render path changed while opening"));
                }
            }
            Ok(file)
        });
        let mut file = match checked {
            Some(result) => result?,
            None => {
                // Diagnose absence without following a rejected ancestor.
                let mut path = workspace.clone();
                for part in [pid.as_str(), "exports"].into_iter().chain(parts.iter().map(String::as_str)) {
                    path.push(part);
                    if super::is_reparse_point(&path.symlink_metadata()?) {
                        break;
                    }
                }
                return Err(io::Error::other("unsafe or inaccessible render"));
            }
        };
        // The project directory may have appeared between the first check and open.
        use crate::speech::archive_import::{project_state, ImportState};
        if project_state(&workspace, &pid).map_err(io::Error::other)? == ImportState::Pending {
            return Ok(refuse(StatusCode::LOCKED, "import_pending", "project import pending"));
        }
        file.rewind()?;
        let key = workspace.join(&pid).join(&name);
        let index = index(&mut file, &key, &pid, &name, head, cancel, #[cfg(test)] scans)?;
        if expected.as_ref().is_some_and(|value| value != &index.revision) {
            return Ok(changed());
        }
        let length = index.stamp.length;
        let mut response = StatusCode::OK.into_response();
        let mut start = 0;
        let mut end = length;
        if !head && headers.contains_key(header::RANGE) {
            if let Some((first, limit)) = range(&headers, length) {
                start = first;
                end = limit;
                *response.status_mut() = StatusCode::PARTIAL_CONTENT;
                response.headers_mut().insert(header::CONTENT_RANGE, format!("bytes {start}-{}/{length}", end - 1).parse().unwrap());
            } else {
                *response.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
                response.headers_mut().insert(header::CONTENT_RANGE, format!("bytes */{length}").parse().unwrap());
                end = 0;
            }
        }
        let out = response.headers_mut();
        out.insert(header::CONTENT_TYPE, mime);
        out.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        out.insert(header::CONTENT_LENGTH, (end - start).into());
        out.insert(REVISION, index.revision.parse().unwrap());
        if !head && start < end {
            let playback = Playback { file, index, position: start, end };
            *response.body_mut() = match playback.body() {
                Err(error) if error.kind() == io::ErrorKind::InvalidData => return Ok(changed()),
                body => body?,
            };
        }
        Ok::<_, io::Error>(response)
    });
    match joined(task.await) {
        Ok(Ok(response)) | Err(response) => response,
        Ok(Err(error)) => unavailable(error),
    }
}
