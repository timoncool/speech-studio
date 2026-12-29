use super::*;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{LazyLock, Weak};
use sha2::{Digest, Sha256};

pub(super) static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn root_id(workspace: &Path) -> Result<String, String> {
    let root = workspace.canonicalize().map_err(|e| e.to_string())?;
    Ok(hash(root.as_os_str().as_encoded_bytes()))
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Ownership {
    workspace: String,
    files: Vec<String>,
    project: String,
    revision: u64,
    takes: BTreeMap<String, String>,
    released: bool,
}

impl Ownership {
    pub(super) fn new(workspace: &Path) -> Result<Self, String> {
        Ok(Self {
            workspace: root_id(workspace)?,
            files: vec![FILE.into(), "project.json".into(), ".project.rev".into()],
            project: String::new(),
            revision: 0,
            takes: BTreeMap::new(),
            released: false,
        })
    }
}

fn regular(path: &Path, directory: bool) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !(if directory { metadata.is_dir() } else { metadata.is_file() }) {
        return Err("unexpected entry".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, GetFileInformationByHandle,
        };
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("reparse point".into());
        }
        if !directory {
            let file = fs::File::open(path).map_err(|e| e.to_string())?;
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // The file stays open for the duration of the handle query.
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
                || info.nNumberOfLinks != 1
            {
                return Err("unverified link count".into());
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !directory && metadata.nlink() != 1 {
            return Err("linked file".into());
        }
    }
    Ok(())
}

fn bytes(path: &Path) -> Result<Vec<u8>, String> {
    regular(path, false)?;
    fs::read(path).map_err(|e| e.to_string())
}

struct Progress {
    original: Marker,
    owned: Ownership,
    blocks: usize,
}

type Record = Mutex<Option<Progress>>;
static OPEN: LazyLock<Mutex<HashMap<PathBuf, Weak<Record>>>> = LazyLock::new(Default::default);

pub(super) struct Tracking {
    dir: PathBuf,
    record: Arc<Record>,
}

impl Drop for Tracking {
    fn drop(&mut self) {
        OPEN.lock().unwrap().remove(&self.dir);
    }
}

pub(super) fn track(dir: &Path, marker: &Marker) -> Option<Tracking> {
    if marker.retention == policy::Retention::Keep {
        return None;
    }
    let record = Arc::new(Mutex::new(Some(Progress {
        original: marker.clone(),
        owned: marker.ownership.clone()?,
        blocks: 0,
    })));
    OPEN.lock().unwrap().insert(dir.into(), Arc::downgrade(&record));
    Some(Tracking { dir: dir.into(), record })
}

pub(in crate::speech) struct Save(Arc<Record>);

pub(in crate::speech) fn before_save(dir: &Path) -> Option<Save> {
    let record = OPEN.lock().unwrap().get(dir)?.upgrade()?;
    {
        let mut guard = record.lock().unwrap();
        let progress = guard.as_ref()?;
        if progress.owned.revision != 0 && !matches!(bytes(&dir.join("project.json")), Ok(data) if hash(&data) == progress.owned.project) {
            *guard = None;
            return None;
        }
    }
    Some(Save(record))
}

impl Save {
    pub(in crate::speech) fn saved(self, dir: &Path, book: &sp::SpeechProject, text: &[u8], internal: bool) {
        let mut guard = self.0.lock().unwrap();
        let Some(mut progress) = guard.take() else { return };
        let owned = &mut progress.owned;
        let count = book.blocks().count();
        if owned.revision == 0 {
            if count != 0 { return; }
        } else if !internal || count < progress.blocks {
            return;
        } else if count == progress.blocks {
            if crate::jobs::current().is_none() { return; }
            let previous = owned.takes.len();
            for block in book.blocks().filter(|b| !b.takes.is_empty()) {
                let name = format!("{}-1.flac", block.id);
                if !sp::is_pid(&block.id) || block.takes.len() != 1 || block.takes[0].file != name
                    || block.takes[0].source == "own" || block.active != Some(1)
                {
                    return;
                }
                if !owned.takes.contains_key(&block.id) {
                    let takes = dir.join("takes");
                    if regular(&takes, true).is_err() { return; }
                    let Ok(audio) = bytes(&takes.join(name)) else { return };
                    owned.takes.insert(block.id.clone(), hash(&audio));
                }
            }
            if owned.takes.len() != previous + 1 { return; }
        }
        progress.blocks = count;
        owned.project = hash(text);
        owned.revision += 1;
        *guard = Some(progress);
    }
}

impl Tracking {
    pub(super) fn finish(&self, workspace: &Path, marker: &Marker, playback: &played::Session) -> Option<Ownership> {
        let progress = self.record.lock().unwrap().take()?;
        let original = progress.original;
        let mut owned = progress.owned;
        if marker.ownership != original.ownership || marker.retention != original.retention
            || marker.revision != "1" || marker.status != Status::Ended || owned.revision == 0
            || owned.takes.len() != progress.blocks
        {
            return None;
        }
        let data = bytes(&workspace.join(&marker.session).join("project.json")).ok()?;
        if hash(&data) != owned.project { return None; }
        let book: sp::SpeechProject = serde_json::from_slice(&data).ok()?;
        for block in book.blocks() {
            if !owned.takes.contains_key(&block.id) || playback.state(block)?["status"] != "complete" {
                return None;
            }
        }
        if !owned.takes.is_empty() {
            owned.files.push("takes".into());
        }
        owned.released = true;
        Some(owned)
    }
}

fn proof(workspace: &Path, pid: &str) -> PathBuf {
    workspace.join(format!(".live-proof-{pid}"))
}

pub(super) fn seal(workspace: &Path, pid: &str, data: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let digest = hash(data);
    fs::File::create_new(proof(workspace, pid))
        .and_then(|mut file| file.write_all(digest.as_bytes()))
        .map_err(|e| e.to_string())
}

pub(super) fn acquire(workspace: &Path, marker: &Marker, window: &str, kind: policy::LeaseKind) -> Result<String, TargetError> {
    let pid = &marker.session;
    if policy::guard_state(workspace, pid).reservation {
        return Err(TargetError::Busy);
    }
    speech::storage::with_snapshot_lock(workspace, pid, false, |_| {
        let Some(current) = Marker::read(workspace, pid)? else { return Ok(Err(TargetError::NoLive)) };
        if current.pinned || current.generation != marker.generation {
            return Ok(Err(TargetError::NoLive));
        }
        if current.ownership.is_some() {
            regular(workspace, true)?;
            regular(&workspace.join(pid), true)?;
        }
        let Ok(token) = policy::acquire(workspace, pid, &marker.generation, window, kind) else {
            return Ok(Err(TargetError::Busy));
        };
        // A process restart is not a release. Only the matching lease can remove its hold.
        if current.ownership.is_some() && current.retention != policy::Retention::Keep {
            let hold = workspace.join(pid).join(format!(".hold-{}", hash(token.as_bytes())));
            if fs::File::create_new(hold).is_err() {
                policy::release(workspace, pid, &marker.generation, window, &token)
                    .map_err(|_| "lease rollback failed")?;
                return Err("cannot persist lease".into());
            }
        }
        Ok(Ok(token))
    }).map_err(|_| TargetError::Failed("cannot reserve Live session".into()))?
}

pub(super) fn released(workspace: &Path, marker: &Marker, token: &str) -> Result<(), TargetError> {
    let hold = workspace.join(&marker.session).join(format!(".hold-{}", hash(token.as_bytes())));
    let failed = || TargetError::Failed("cannot clear Live lease".into());
    if hold.try_exists().map_err(|_| failed())? {
        regular(workspace, true).map_err(|_| failed())?;
        regular(&workspace.join(&marker.session), true).map_err(|_| failed())?;
        if !bytes(&hold).map_err(|_| failed())?.is_empty() { return Err(failed()); }
        fs::remove_file(hold).map_err(|_| failed())?;
    }
    if marker.ownership.is_some() {
        WAKE.notify_one();
    }
    Ok(())
}

fn eligible(marker: &Marker, workspace: &str, pid: &str, now: u64, busy: bool) -> bool {
    let (Some(owned), Some(end), Some(deadline)) = (&marker.ownership, marker.ended_at, marker.expires_at) else {
        return false;
    };
    !busy && marker.version == 1 && marker.origin == "say" && marker.session == pid
        && marker.revision == "1" && marker.status == Status::Ended && !marker.pinned
        && marker.created_at > 0 && marker.created_at <= end && deadline <= now
        && marker.retention != policy::Retention::Keep && marker.retention.expires_at(end) == Some(deadline)
        && owned.workspace == workspace && owned.released && owned.revision > 0
}

fn names(dir: &Path) -> Result<Vec<String>, String> {
    regular(dir, true)?;
    fs::read_dir(dir).map_err(|e| e.to_string())?.map(|entry| {
        entry.map_err(|e| e.to_string())?.file_name().into_string().map_err(|_| "invalid name".into())
    }).collect()
}

fn verify(dir: &Path, owned: &Ownership, seal: &str, partial: bool) -> Result<Vec<PathBuf>, String> {
    let mut expected = vec![FILE, "project.json", ".project.rev"];
    if !owned.takes.is_empty() { expected.push("takes"); }
    let entries = names(dir)?;
    if !entries.iter().any(|name| name == FILE) || owned.files != expected || (!partial && entries.len() != expected.len()) {
        return Err("inventory changed".into());
    }
    let mut files = Vec::new();
    for name in entries {
        let path = dir.join(&name);
        match name.as_str() {
            FILE if hash(&bytes(&path)?) == seal => continue,
            "project.json" if hash(&bytes(&path)?) == owned.project => files.push(path),
            ".project.rev" if bytes(&path)? == owned.revision.to_string().as_bytes() => files.push(path),
            "takes" if !owned.takes.is_empty() => {
                let takes = names(&path)?;
                if !partial && takes.len() != owned.takes.len() { return Err("missing take".into()); }
                for take in takes {
                    let id = take.strip_suffix("-1.flac").ok_or("unknown take")?;
                    if !sp::is_pid(id) || owned.takes.get(id) != Some(&hash(&bytes(&path.join(&take))?)) {
                        return Err("take changed".into());
                    }
                    files.push(path.join(take));
                }
            }
            _ => return Err("unowned entry".into()),
        }
    }
    Ok(files)
}

fn busy_now(workspace: &Path, marker: &Marker) -> bool {
    let pid = &marker.session;
    activity_busy_sync(workspace, marker, pid) || !speech::jobs::queue_of(pid).is_empty()
        || policy::guard_state(workspace, pid).playback_uncertain()
        || policy::playback(workspace, pid).is_some_and(|p| p.generation != marker.generation)
}

fn retire(
    workspace: &Path, pid: &str, mut jobs: crate::jobs::Retirement,
    move_dir: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<bool, String> {
    regular(workspace, true)?;
    let root = root_id(workspace)?;
    let live = workspace.join(pid);
    let grave = workspace.join(format!(".live-retired-{pid}"));
    let staged = grave.join("data");
    let proof_file = proof(workspace, pid);
    let seal = String::from_utf8(bytes(&proof_file)?).map_err(|_| "invalid receipt")?;
    let exists = |path: &Path| match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    };
    let resumed = !exists(&live)?;
    if exists(&grave)? { regular(&grave, true)?; }
    let source = if resumed { &staged } else { &live };
    regular(source, true)?;
    if fs::symlink_metadata(source.join(FILE)).map_err(|e| e.to_string())?.len() > 1024 * 1024 {
        return Err("oversized marker".into());
    }
    let raw = bytes(&source.join(FILE))?;
    if hash(&raw) != seal { return Ok(false); }
    let marker = Marker::parse(&raw)?;
    marker.validate(pid)?;
    if !eligible(&marker, &root, pid, policy::now(), busy_now(workspace, &marker)) {
        return Ok(false);
    }
    let owned = marker.ownership.as_ref().ok_or("missing ownership")?;
    let Ok(reservation) = policy::reserve(workspace, pid, &marker.generation, policy::Target::Delete) else {
        return Ok(false);
    };
    speech::storage::with_snapshot_lock(workspace, pid, false, |_| {
        // Live synthesis is not persistent. Even a completed job.json is not ours.
        let check = || -> Result<(), String> {
            regular(workspace, true)?;
            if root_id(workspace)? != root || bytes(&proof_file)? != seal.as_bytes()
                || !reservation.is_active() || !eligible(&marker, &root, pid, policy::now(), busy_now(workspace, &marker))
                || exists(&live)? == resumed
            {
                return Err("reservation changed".into());
            }
            verify(source, owned, &seal, resumed)?;
            Ok(())
        };
        check()?;
        if !resumed {
            if !exists(&grave)? {
                fs::create_dir(&grave).map_err(|e| e.to_string())?;
            }
            AppState::delete_with_revision(&live, || {
                if !names(&grave)?.is_empty() { return Err("occupied destination".into()); }
                check()?;
                move_dir(&live, &staged).map_err(|e| e.to_string())
            })?;
        }
        regular(&grave, true)?;
        let files = verify(&staged, owned, &seal, resumed)?;
        jobs.committed = true;
        reservation.commit();
        if !resumed {
            crate::app::publish(json!({"changed":"projects","pid":pid,"by":"studio"}));
        }
        for path in files {
            regular(&grave, true)?;
            regular(&staged, true)?;
            if path.parent() != Some(staged.as_path()) {
                regular(&staged.join("takes"), true)?;
            }
            regular(&path, false)?;
            fs::remove_file(path).map_err(|e| e.to_string())?;
        }
        let takes = staged.join("takes");
        if exists(&takes)? { fs::remove_dir(takes).map_err(|e| e.to_string())?; }
        fs::remove_file(staged.join(FILE)).map_err(|e| e.to_string())?;
        fs::remove_dir(&staged).map_err(|e| e.to_string())?;
        fs::remove_file(proof_file).map_err(|e| e.to_string())?;
        Ok(true)
    })
}

pub(crate) async fn run(workspace: PathBuf, queue: JobQueue) {
    loop {
        let root = workspace.clone();
        let scan = tokio::task::spawn_blocking(move || names(&root)).await;
        if let Ok(Ok(entries)) = scan {
            for name in entries {
                let Some(pid) = name.strip_prefix(".live-proof-").filter(|pid| sp::is_pid(pid)) else { continue };
                let root = workspace.clone();
                let id = pid.to_owned();
                let due = tokio::task::spawn_blocking(move || {
                    regular(&root, true)?;
                    let dir = root.join(&id);
                    if !dir.try_exists().map_err(|e| e.to_string())? { return Ok::<_, String>(true); }
                    regular(&dir, true)?;
                    Ok(Marker::read(&root, &id)?.is_some_and(|m| !m.pinned && m.expires_at.is_some_and(|t| t <= policy::now())))
                }).await;
                match due {
                    Ok(Ok(true)) => (),
                    Ok(Ok(false)) => continue,
                    _ => {
                        tracing::warn!("Live retention: unavailable");
                        continue;
                    }
                }
                let Some(reservation) = queue.reserve_retirement(pid).await else { continue };
                let root = workspace.clone();
                let id = pid.to_owned();
                match tokio::task::spawn_blocking(move || retire(&root, &id, reservation, |a, b| fs::rename(a, b))).await {
                    Ok(Ok(true)) => tracing::info!("Live retention: retired"),
                    Ok(Ok(false)) => (),
                    _ => tracing::warn!("Live retention: deferred"),
                }
            }
        } else {
            tracing::warn!("Live retention: scan failed");
        }
        tokio::select! {
            _ = WAKE.notified() => (),
            _ = tokio::time::sleep(Duration::from_secs(60)) => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{JobKind, JobMeta};

    fn session(workspace: &Path, pid: &str) -> sp::SpeechProject {
        let mut book = sp::from_text("Live", "", "N");
        book.chapters[0].blocks.clear();
        let activity = create(workspace, pid, &book).unwrap();
        assert!(activity.try_finish(workspace, pid).unwrap());
        book
    }

    async fn attempt(queue: &JobQueue, workspace: &Path, pid: &str) -> Result<bool, String> {
        let Some(guard) = queue.reserve_retirement(pid).await else { return Ok(false) };
        retire(workspace, pid, guard, |a, b| fs::rename(a, b))
    }

    #[tokio::test]
    async fn deadline_restart_move_failure_retry_and_late_save() {
        let clock = policy::test_clock(1_750_000_000);
        let temp = tempfile::tempdir().unwrap();
        let ws = temp.path().join("workspace");
        fs::create_dir(&ws).unwrap();
        let queue = JobQueue::new();
        let pid = "expiry";
        session(&ws, "kept");
        let kept = ws.join("kept/project.json");
        let neighbor = bytes(&kept).unwrap();
        assert!(policy::update(&ws, "0", policy::Retention::Day).is_ok());
        let book = session(&ws, pid);
        let marker = Marker::read(&ws, pid).unwrap().unwrap();
        let deadline = marker.expires_at.unwrap();
        let root = root_id(&ws).unwrap();
        assert!(!eligible(&Marker::read(&ws, "kept").unwrap().unwrap(), &root, "kept", deadline, false));
        assert!(!eligible(&marker, "another", pid, deadline, false));
        let mut old = marker.clone();
        old.ownership = None;
        assert!(!eligible(&old, &root, pid, deadline, false));
        policy::forget_session(&ws, pid);
        clock.set(deadline - 1);
        assert!(!attempt(&queue, &ws, pid).await.unwrap());
        clock.set(deadline);
        assert!(eligible(&marker, &root, pid, deadline, false));
        let guard = queue.reserve_retirement(pid).await.unwrap();
        let original = bytes(&ws.join(pid).join("project.json")).unwrap();
        let mut invoked = false;
        assert!(retire(&ws, pid, guard, |_, _| {
            invoked = true;
            Err(ErrorKind::PermissionDenied.into())
        }).is_err());
        assert!(invoked);
        assert_eq!(bytes(&ws.join(pid).join("project.json")).unwrap(), original);
        assert!(attempt(&queue, &ws, pid).await.unwrap());
        assert!(!attempt(&queue, &ws, pid).await.unwrap());
        assert!(speech::save(&ws, pid, &book).is_err());
        assert!(!ws.join(pid).exists());
        assert_eq!(bytes(&kept).unwrap(), neighbor);
    }

    #[tokio::test]
    async fn restart_does_not_release_a_player_or_bypass_staged_inventory() {
        let _clock = policy::test_clock(1_750_000_000);
        let temp = tempfile::tempdir().unwrap();
        let ws = temp.path().join("workspace");
        fs::create_dir(&ws).unwrap();
        assert!(policy::update(&ws, "0", policy::Retention::None).is_ok());
        let queue = JobQueue::new();
        session(&ws, "lost");
        let marker = Marker::read(&ws, "lost").unwrap().unwrap();
        acquire(&ws, &marker, "window", policy::LeaseKind::Player).unwrap();
        policy::forget_session(&ws, "lost");
        let original = bytes(&ws.join("lost/project.json")).unwrap();
        assert!(attempt(&queue, &ws, "lost").await.is_err());
        assert_eq!(bytes(&ws.join("lost/project.json")).unwrap(), original);

        let pid = "staged";
        let book = session(&ws, pid);
        let guard = queue.reserve_retirement(pid).await.unwrap();
        assert!(retire(&ws, pid, guard, |a, b| {
            fs::rename(a, b)?;
            Err(ErrorKind::Interrupted.into())
        }).is_err());
        let staged = ws.join(".live-retired-staged/data");
        assert!(staged.join("project.json").exists());
        assert!(speech::save(&ws, pid, &book).is_err());
        let restarted = JobQueue::new();
        policy::forget_session(&ws, pid);
        assert!(attempt(&restarted, &ws, pid).await.unwrap());
        assert!(!staged.exists());
        assert_eq!(bytes(&ws.join("lost/project.json")).unwrap(), original);
    }

    #[tokio::test]
    async fn none_waits_for_windows_node_end_and_frame_and_excludes_new_jobs() {
        let clock = policy::test_clock(1_750_000_000);
        let temp = tempfile::tempdir().unwrap();
        let ws = temp.path().join("workspace");
        fs::create_dir(&ws).unwrap();
        assert!(policy::update(&ws, "0", policy::Retention::None).is_ok());
        let queue = JobQueue::new();
        let pid = "consumers";
        session(&ws, pid);
        let marker = Marker::read(&ws, pid).unwrap().unwrap();
        let reader = acquire(&ws, &marker, "a", policy::LeaseKind::Reader).unwrap();
        let other = acquire(&ws, &marker, "b", policy::LeaseKind::Reader).unwrap();
        let player = acquire(&ws, &marker, "b", policy::LeaseKind::Player).unwrap();
        clock.set(policy::now() + 86400);
        for (window, token) in [("a", reader), ("b", other), ("b", player)] {
            assert!(!attempt(&queue, &ws, pid).await.unwrap());
            policy::release(&ws, pid, &marker.generation, window, &token).unwrap();
            released(&ws, &marker, &token).unwrap();
        }
        let (release, wait) = std::sync::mpsc::channel();
        let (_, result) = queue.enqueue_awaitable(JobMeta::new(JobKind::Frame, Some(pid)), Box::new(move |_| {
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(Value::Null)
        })).await.unwrap();
        assert!(!attempt(&queue, &ws, pid).await.unwrap());
        release.send(()).unwrap();
        result.await.unwrap().unwrap();
        let guard = queue.reserve_retirement(pid).await.unwrap();
        assert!(queue.enqueue(JobMeta::new(JobKind::Synth, Some(pid)), Box::new(|_| Ok(Value::Null))).await.is_err());
        assert!(retire(&ws, pid, guard, |a, b| fs::rename(a, b)).unwrap());
    }

    #[tokio::test]
    async fn issued_audio_requires_a_confirmed_end_and_unchanged_bytes() {
        let _clock = policy::test_clock(1_750_000_000);
        let temp = tempfile::tempdir().unwrap();
        let ws = temp.path().join("workspace");
        fs::create_dir(&ws).unwrap();
        assert!(policy::update(&ws, "0", policy::Retention::None).is_ok());
        let queue = JobQueue::new();
        for pid in ["pending", "confirmed", "changed"] {
            let mut book = sp::from_text("Live", "", "N");
            book.chapters[0].blocks.clear();
            let activity = create(&ws, pid, &book).unwrap();
            let block = sp::Block {
                id: "line".into(), speaker: "N".into(), text: "Hello.".into(), ..Default::default()
            };
            speech::edit(&ws, pid, |book| book.chapters[0].blocks.push(block.clone())).unwrap();
            activity.playback.register(&[block.id.clone()], &[block.text.clone()]);
            let track = activity.playback.block(&block.id).unwrap();
            {
                let mut stream = track.lock().unwrap();
                stream.begin(1, Some(7));
                stream.issued(1, 7, 0, &[0.1, 0.2]);
                stream.finish(1, 2, true);
            }
            let takes = ws.join(pid).join("takes");
            fs::create_dir(&takes).unwrap();
            let audio = takes.join("line-1.flac");
            fs::write(&audio, b"fLaC").unwrap();
            let root = ws.clone();
            let (_, result) = queue.enqueue_awaitable(JobMeta::new(JobKind::Synth, Some(pid)), Box::new(move |_| {
                speech::edit(&root, pid, |book| {
                    let line = book.block_mut("line").unwrap();
                    line.takes.push(sp::Take { n: 1, file: "line-1.flac".into(), created: sp::now(), ..Default::default() });
                    line.active = Some(1);
                })?;
                Ok(Value::Null)
            })).await.unwrap();
            result.await.unwrap().unwrap();
            if pid != "pending" {
                activity.playback.confirm(&block, 7, played::Receipt {
                    attempt: 1, from: 0, to: 2, end: played::End::Finished,
                }).unwrap();
            }
            assert!(activity.try_finish(&ws, pid).unwrap());
            drop(activity);
            if pid == "changed" { fs::write(&audio, b"replacement").unwrap(); }
            if pid == "confirmed" {
                assert!(attempt(&queue, &ws, pid).await.unwrap());
                assert!(!audio.exists());
            } else {
                let original = bytes(&audio).unwrap();
                assert!(attempt(&queue, &ws, pid).await.is_err());
                assert_eq!(bytes(&audio).unwrap(), original);
            }
        }
    }

    #[tokio::test]
    async fn edits_pins_undo_and_unknown_files_are_not_disposable() {
        let _clock = policy::test_clock(1_750_000_000);
        let temp = tempfile::tempdir().unwrap();
        let ws = temp.path().join("workspace");
        fs::create_dir(&ws).unwrap();
        assert!(policy::update(&ws, "0", policy::Retention::None).is_ok());
        let queue = JobQueue::new();
        for pid in ["edited", "undo", "promoted", "export", "retry", "unconfirmed"] {
            session(&ws, pid);
            let dir = ws.join(pid);
            match pid {
                "edited" => speech::edit(&ws, pid, |book| book.name = "changed".into()).unwrap(),
                "undo" => pin_after_restore(&ws, pid).unwrap(),
                "promoted" => {
                    let mut marker = Marker::read(&ws, pid).unwrap().unwrap();
                    marker.pinned = true;
                    marker.write(&ws).unwrap();
                }
                "export" => fs::write(dir.join("external.wav"), b"mine").unwrap(),
                "retry" => crate::jobs::store::write_queued(&dir, "synth", &json!({}), "job").unwrap(),
                _ => fs::write(dir.join(FILE), b"{}").unwrap(),
            }
            let snapshot = || names(&dir).unwrap().into_iter().map(|name| {
                let data = bytes(&dir.join(&name)).unwrap();
                (name, data)
            }).collect::<BTreeMap<_, _>>();
            let before = snapshot();
            let guard = queue.reserve_retirement(pid).await.unwrap();
            assert!(!matches!(retire(&ws, pid, guard, |_, _| panic!("unexpected move")), Ok(true)));
            assert_eq!(snapshot(), before);
        }
    }
}
