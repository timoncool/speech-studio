use super::{jobs, Path, PathBuf, Value, json, storage};
use crate::app::PROJECT_CHANGED;
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TTL: Duration = Duration::from_secs(24 * 3600);
const MISSING: &str = "preview_not_found";
pub(super) const EXPIRED: &str = "expired";

pub(crate) fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub(super) fn plain(path: &Path, directory: bool) -> Result<fs::Metadata, String> {
    let metadata = fs::symlink_metadata(path).map_err(|_| MISSING)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(MISSING.into());
        }
    }
    if (directory && !metadata.is_dir()) || (!directory && !metadata.is_file()) {
        return Err(MISSING.into());
    }
    Ok(metadata)
}

#[derive(PartialEq)]
struct Stamp {
    bytes: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
    digest: blake3::Hash,
}

impl Stamp {
    fn read(path: &Path) -> Result<Self, String> {
        Self::copy(path, std::io::sink())
    }

    fn copy(path: &Path, mut output: impl Write) -> Result<Self, String> {
        plain(path, false)?;
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_FLAG_OPEN_REPARSE_POINT: don't follow a link swapped in after validation.
            options.custom_flags(0x0020_0000);
        }
        let mut file = options.open(path).map_err(|_| MISSING)?;
        let meta = file.metadata().map_err(|_| MISSING)?;
        if !meta.is_file() {
            return Err(MISSING.into());
        }
        let mut hash = blake3::Hasher::new();
        let mut buffer = [0; 65536];
        loop {
            jobs::check_cancelled()?;
            let n = file.read(&mut buffer).map_err(|_| MISSING)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
            output.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
        }
        let modified = meta.modified().map_err(|_| MISSING)?;
        let after = plain(path, false)?;
        if meta.len() == 0 || meta.len() != after.len() || modified != after.modified().map_err(|_| MISSING)? {
            return Err(PROJECT_CHANGED.into());
        }
        Ok(Self { bytes: meta.len(), modified, created: meta.created().ok(), digest: hash.finalize() })
    }
}

#[derive(PartialEq)]
pub(super) struct Source {
    root: PathBuf,
    pub(super) path: PathBuf,
    stamp: Stamp,
}

impl Source {
    pub(super) fn capture(root: &Path, pid: &str, rev: u64, end: f64) -> Result<Self, String> {
        if !crate::platform::workspace::is_pid(pid) {
            return Err(MISSING.into());
        }
        let dir = root.join(pid);
        plain(root, true)?;
        plain(&dir, true)?;
        plain(&dir.join("project.json"), false)?;
        let (project, revision) = storage::snapshot(root, pid).map_err(|_| PROJECT_CHANGED)?;
        if rev != revision {
            return Err(PROJECT_CHANGED.into());
        }
        if project.source.contains(['/', '\\', ':']) || project.source.contains("..")
            || !crate::listening::project::is_media(&project.source)
        {
            return Err(MISSING.into());
        }
        if project.duration > 0.0 && end > project.duration {
            return Err("range exceeds source".into());
        }
        let path = dir.join(project.source);
        let stamp = Stamp::read(&path)?;
        if crate::app::project_revision_at(&dir).map_err(|_| PROJECT_CHANGED)? != rev {
            return Err(PROJECT_CHANGED.into());
        }
        Ok(Self { root: root.to_owned(), path, stamp })
    }

    pub(super) fn copy_into(&self, work: &Path) -> Result<PathBuf, String> {
        let path = work.join("input").with_extension(self.path.extension().ok_or(MISSING)?);
        plain(&self.root, true)?;
        plain(self.path.parent().ok_or(MISSING)?, true)?;
        let output = fs::File::create_new(&path).map_err(|e| e.to_string())?;
        if Stamp::copy(&self.path, output)? != self.stamp {
            return Err(PROJECT_CHANGED.into());
        }
        Ok(path)
    }

    fn verify(&self, pid: &str, rev: u64) -> Result<(), String> {
        let current = Self::capture(&self.root, pid, rev, 0.0)
            .map_err(|e| if e == jobs::CANCELLED { jobs::CANCELLED } else { PROJECT_CHANGED })?;
        if *self != current {
            return Err(PROJECT_CHANGED.into());
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct PreviewInfo {
    pub(crate) operation: String,
    pub(crate) project_id: String,
    pub(crate) rev: u64,
    pub(crate) start: f64,
    pub(crate) end: f64,
    pub(crate) rate: u32,
    pub(crate) frames: u32,
    pub(crate) expires_at_ms: u64,
}

struct Entry {
    source: Source,
    info: PreviewInfo,
    directory: tempfile::TempDir,
    tracks: Vec<(PathBuf, Stamp)>,
    deadline: Instant,
}

static PREVIEWS: LazyLock<Mutex<HashMap<String, Arc<Entry>>>> = LazyLock::new(Mutex::default);

pub(crate) struct PreviewLease {
    pub(crate) info: PreviewInfo,
    pub(crate) tracks: Vec<PathBuf>,
    _entry: Arc<Entry>,
}

impl PreviewLease {
    pub(super) fn write_single(&self, output: &fs::File) -> Result<blake3::Hash, String> {
        let [(track, stamp)] = self._entry.tracks.as_slice() else {
            return Err("single track required".into());
        };
        if Stamp::copy(track, output)? != *stamp {
            return Err(MISSING.into());
        }
        Ok(stamp.digest)
    }

    pub(super) fn check_live(&self, id: &str) -> Result<(), String> {
        let entry = lookup(&self._entry.source.root, &self.info.project_id, id)?;
        if !Arc::ptr_eq(&entry, &self._entry) {
            return Err(EXPIRED.into());
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) fn revoke(id: &str) {
    PREVIEWS.lock().unwrap().remove(id);
}

fn now_ms() -> Result<u64, String> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_millis() as u64)
}

struct Cleanup(String);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let removed = PREVIEWS.lock().unwrap().remove(&self.0);
        drop(removed);
    }
}

pub(super) fn publish(
    source: Source, info: PreviewInfo, directory: tempfile::TempDir, count: usize,
) -> Result<Value, String> {
    publish_output(source, info, directory, Output::Tracks(count))
}

pub(super) enum Output {
    Tracks(usize),
    #[allow(dead_code)]
    Markers(Vec<u32>),
}

pub(super) fn publish_output(
    source: Source, mut info: PreviewInfo, directory: tempfile::TempDir, output: Output,
) -> Result<Value, String> {
    let count = match &output {
        Output::Tracks(0) => return Err("empty preview".into()),
        Output::Tracks(n) => *n,
        Output::Markers(frames) => {
            if frames.is_empty() || frames.iter().any(|&f| f >= info.frames)
                || frames.windows(2).any(|pair| pair[0] >= pair[1])
            {
                return Err("invalid preview markers".into());
            }
            0
        }
    };
    if info.frames == 0 || info.rate == 0 {
        return Err("empty preview".into());
    }
    plain(directory.path(), true)?;
    let mut tracks = Vec::new();
    for index in 0..count {
        let path = directory.path().join(format!("{index}.wav"));
        let stamp = Stamp::read(&path)?;
        let reader = hound::WavReader::open(&path).map_err(|_| "invalid preview audio")?;
        if reader.duration() != info.frames || reader.spec().sample_rate != info.rate {
            return Err("preview dimensions mismatch".into());
        }
        tracks.push((path, stamp));
    }
    source.verify(&info.project_id, info.rev)?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let deadline = Instant::now() + TTL;
    info.expires_at_ms = now_ms()? + TTL.as_millis() as u64;
    let mut result = json!({
        "preview_id":id,"project_id":info.project_id,"rev":info.rev,"start":info.start,"end":info.end,
        "rate":info.rate,"expires_at_ms":info.expires_at_ms,
        "tracks":(0..count).map(|index| json!({"index":index,"frames":info.frames})).collect::<Vec<_>>()
    });
    if let Output::Markers(frames) = output {
        result["markers"] = json!(frames);
    }
    let entry = Arc::new(Entry { source, info, directory, tracks, deadline });
    let ctl = jobs::current().ok_or("preview requires a job")?;
    ctl.commit_preview(|| {
        PREVIEWS.lock().unwrap().insert(id.clone(), entry);
        let cleanup = Cleanup(id);
        tokio::spawn(async move {
            tokio::time::sleep_until(deadline.into()).await;
            drop(cleanup);
        });
    })?;
    Ok(result)
}

fn lookup(root: &Path, pid: &str, id: &str) -> Result<Arc<Entry>, String> {
    lookup_at(root, pid, id, now_ms()?)
}

fn lookup_at(root: &Path, pid: &str, id: &str, now: u64) -> Result<Arc<Entry>, String> {
    if !valid_id(id) || !crate::platform::workspace::is_pid(pid) {
        return Err(MISSING.into());
    }
    let mut entries = PREVIEWS.lock().unwrap();
    let entry = entries.get(id).ok_or(EXPIRED)?;
    if entry.source.root != root || entry.info.project_id != pid {
        return Err(MISSING.into());
    }
    if Instant::now() >= entry.deadline || now >= entry.info.expires_at_ms {
        entries.remove(id);
        return Err(EXPIRED.into());
    }
    Ok(entry.clone())
}

pub(crate) fn resolve(root: &Path, pid: &str, preview_id: &str, rev: u64) -> Result<PreviewLease, String> {
    let entry = lookup(root, pid, preview_id)?;
    if entry.info.rev != rev {
        return Err(PROJECT_CHANGED.into());
    }
    plain(entry.directory.path(), true)?;
    let mut tracks = Vec::new();
    for (path, stamp) in &entry.tracks {
        if Stamp::read(path)? != *stamp {
            return Err(MISSING.into());
        }
        tracks.push(path.clone());
    }
    entry.source.verify(pid, rev)?;
    lookup(root, pid, preview_id)?;
    Ok(PreviewLease { info: entry.info.clone(), tracks, _entry: entry })
}

pub(super) fn audio(root: &Path, pid: &str, id: &str, index: usize) -> Result<Vec<u8>, String> {
    let entry = lookup(root, pid, id)?;
    let (_, stamp) = entry.tracks.get(index).ok_or(MISSING)?;
    let lease = resolve(root, pid, id, entry.info.rev)?;
    let mut bytes = Vec::new();
    if Stamp::copy(&lease.tracks[index], &mut bytes)? != *stamp {
        return Err(MISSING.into());
    }
    entry.source.verify(pid, lease.info.rev)?;
    lookup(root, pid, id)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::{fixture, PID};

    fn staged(root: &Path, rev: u64) -> (Source, PreviewInfo, tempfile::TempDir) {
        let source = Source::capture(root, PID, rev, 1.0).unwrap();
        let directory = tempfile::tempdir().unwrap();
        fs::copy(&source.path, directory.path().join("0.wav")).unwrap();
        let info = PreviewInfo {
            operation: "isolate_speech".into(), project_id: PID.into(), rev,
            start: 0.0, end: 1.0, rate: 8000, frames: 8000, expires_at_ms: 0,
        };
        (source, info, directory)
    }

    async fn render(root: &Path, rev: u64, count: usize) -> (Value, PathBuf) {
        let (source, info, directory) = staged(root, rev);
        let path = directory.path().join("0.wav");
        let queue = jobs::JobQueue::new();
        let meta = jobs::JobMeta::new(jobs::JobKind::Separate, Some(PID));
        let id = queue.enqueue(meta, Box::new(move |_| publish(source, info, directory, count))).await.unwrap();
        (queue.wait(&id, 10).await.unwrap(), path)
    }

    #[tokio::test]
    async fn cancel_during_read_prevents_even_a_marker_commit() {
        struct Gate(Option<tokio::sync::oneshot::Sender<()>>, std::sync::mpsc::Receiver<()>);
        impl Write for Gate {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if let Some(ready) = self.0.take() {
                    ready.send(()).unwrap();
                    self.1.recv_timeout(Duration::from_secs(10)).unwrap();
                }
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
        }
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let (_, rev) = fixture(ws);
        let (source, info, directory) = staged(ws, rev);
        let queue = jobs::JobQueue::new();
        let meta = jobs::JobMeta::new(jobs::JobKind::Separate, Some(PID));
        let (ready, reading) = tokio::sync::oneshot::channel();
        let (resume, wait) = std::sync::mpsc::channel();
        let job = queue.enqueue(meta, Box::new(move |_| {
            assert_eq!(Stamp::copy(&source.path, Gate(Some(ready), wait)).err().unwrap(), jobs::CANCELLED);
            publish_output(source, info, directory, Output::Markers(vec![1]))
        })).await.unwrap();
        reading.await.unwrap();
        queue.cancel(&job).await.unwrap();
        resume.send(()).unwrap();
        let done = queue.wait(&job, 10).await.unwrap();
        assert_eq!(done["status"], "cancelled");
        assert!(done["result"].is_null());
        assert!(!PREVIEWS.lock().unwrap().values().any(|entry| entry.source.root == ws));
    }

    #[tokio::test]
    async fn second_track_failure_removes_only_staging() {
        let root = tempfile::tempdir().unwrap();
        let (_, rev) = fixture(root.path());
        let (first, path) = render(root.path(), rev, 1).await;
        let (failed, partial) = render(root.path(), rev, 2).await;
        assert_eq!(failed["status"], "error", "{failed}");
        assert!(failed["result"].is_null());
        assert!(!partial.exists());
        let id = first["result"]["preview_id"].as_str().unwrap();
        assert_eq!(audio(root.path(), PID, id, 0).unwrap(), fs::read(path).unwrap());
    }

    #[tokio::test]
    async fn revision_change_during_processing_rejects_publication() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let (_, rev) = fixture(ws);
        let (source, info, directory) = staged(ws, rev);
        let track = directory.path().join("0.wav");
        let (mut project, _) = storage::snapshot(ws, PID).unwrap();
        project.name = "edited".into();
        storage::save_exact(ws, PID, rev, &project).unwrap();
        assert_eq!(publish(source, info, directory, 1).unwrap_err(), PROJECT_CHANGED);
        assert!(!track.exists());
    }

    #[tokio::test]
    async fn cancellation_after_commit_cannot_revoke_a_published_track() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let (_, rev) = fixture(ws);
        let (source, info, directory) = staged(ws, rev);
        let queue = jobs::JobQueue::new();
        let meta = jobs::JobMeta::new(jobs::JobKind::Separate, Some(PID));
        let (committed, published) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let job = queue.enqueue(meta, Box::new(move |_| {
            let result = publish(source, info, directory, 1)?;
            committed.send(result.clone()).unwrap();
            wait.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok(result)
        })).await.unwrap();
        let result = published.await.unwrap();
        assert!(matches!(queue.cancel(&job).await, Err(jobs::CancelError::Finished)));
        release.send(()).unwrap();
        assert_eq!(queue.wait(&job, 10).await.unwrap()["result"], result);
        assert!(resolve(ws, PID, result["preview_id"].as_str().unwrap(), rev).is_ok());
    }

    #[tokio::test]
    async fn marker_expiry_rejects_new_leases_and_releases_staging_after_the_last_reader() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let (_, rev) = fixture(ws);
        let (source, mut info, directory) = staged(ws, rev);
        info.operation = "beat".into();
        fs::remove_file(directory.path().join("0.wav")).unwrap();
        let path = directory.path().to_owned();
        let queue = jobs::JobQueue::new();
        let meta = jobs::JobMeta::new(jobs::JobKind::Separate, Some(PID));
        let before = now_ms().unwrap();
        let job = queue.enqueue(meta, Box::new(move |_| {
            publish_output(source, info, directory, Output::Markers(vec![0]))
        })).await.unwrap();
        let done = queue.wait(&job, 10).await.unwrap();
        let id = done["result"]["preview_id"].as_str().unwrap();
        let lease = resolve(ws, PID, id, rev).unwrap();
        let expires = lease.info.expires_at_ms;
        assert!((before + 86_400_000..=now_ms().unwrap() + 86_400_000).contains(&expires));
        assert!(lookup_at(ws, PID, id, expires - 1).is_ok());
        assert_eq!(lookup_at(ws, PID, id, expires).err().unwrap(), EXPIRED);
        assert_eq!(resolve(ws, PID, id, rev).err().unwrap(), EXPIRED);
        assert!(path.exists());
        drop(lease);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn expiry_denies_new_reads_but_preserves_the_open_lease() {
        use axum::extract::{State, Path as AxPath};
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let ws = &state.workspace;
        let (_, rev) = fixture(ws);
        let before = now_ms().unwrap();
        let (job, path) = render(ws, rev, 1).await;
        let id = job["result"]["preview_id"].as_str().unwrap();
        let lease = resolve(ws, PID, id, rev).unwrap();
        assert_eq!(lease.info.operation, "isolate_speech");
        assert_eq!(lease.info.frames, 8000);
        let expires = lease.info.expires_at_ms;
        assert!((before + 86_400_000..=now_ms().unwrap() + 86_400_000).contains(&expires));
        assert!(lookup_at(ws, PID, id, expires - 1).is_ok());
        assert_eq!(lookup_at(ws, PID, id, expires).err().unwrap(), EXPIRED);
        assert_eq!(resolve(ws, PID, id, rev).err().unwrap(), EXPIRED);
        let response = super::super::process_audio(State(state.clone()), AxPath((PID.into(), id.into(), 0))).await;
        assert_eq!(response.status(), axum::http::StatusCode::GONE);
        assert_eq!(fs::read(&lease.tracks[0]).unwrap(), fs::read(ws.join(PID).join("source.wav")).unwrap());
        drop(lease);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn workspace_revision_and_track_are_bound() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let (_, rev) = fixture(ws);
        let other = tempfile::tempdir().unwrap();
        fixture(other.path());
        let (job, path) = render(ws, rev, 1).await;
        let id = job["result"]["preview_id"].as_str().unwrap();
        assert_eq!(resolve(other.path(), PID, id, rev).err().unwrap(), MISSING);
        assert_eq!(resolve(ws, PID, id, rev + 1).err().unwrap(), PROJECT_CHANGED);
        let (mut project, _) = storage::snapshot(ws, PID).unwrap();
        project.name = "new".into();
        storage::save_exact(ws, PID, rev, &project).unwrap();
        assert_eq!(resolve(ws, PID, id, rev).err().unwrap(), PROJECT_CHANGED);
        fs::write(path, b"not the issued track").unwrap();
        assert_eq!(resolve(ws, PID, id, rev).err().unwrap(), MISSING);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn links_never_supply_audio() {
        let root = tempfile::tempdir().unwrap();
        let (source, rev) = fixture(root.path());
        let (job, track) = render(root.path(), rev, 1).await;
        let id = job["result"]["preview_id"].as_str().unwrap();
        fs::remove_file(&track).unwrap();
        std::os::unix::fs::symlink(&source, track).unwrap();
        assert!(audio(root.path(), PID, id, 0).is_err());
        let outside = root.path().join("outside.wav");
        fs::rename(&source, &outside).unwrap();
        std::os::unix::fs::symlink(outside, source).unwrap();
        assert!(Source::capture(root.path(), PID, rev, 1.0).is_err());
    }
}
