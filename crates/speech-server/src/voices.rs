mod api;
mod exact_copies;
#[path = "speech/package/checked_zip.rs"]
pub(crate) mod checked_zip;
pub(crate) mod fx;
mod jobs;
mod library;
mod namespace;
mod profiles;
#[path = "voices/record.rs"]
mod recorder;
pub(crate) mod record {
    use super::{library, recorder};
    use std::path::{Path, PathBuf};
    pub(crate) use super::recorder::*;

    // The recorder owns the WAV writer on another thread until finalize returns.
    // Serialize the reservation handoff with both ways to stop that thread.
    static ACTIVE: std::sync::Mutex<Option<(PathBuf, std::fs::File)>> = std::sync::Mutex::new(None);

    pub(super) fn reserve(path: &Path) -> Result<std::fs::File, String> {
        let dir = path.parent().ok_or(library::CHANGED)?;
        let name = path.file_stem().and_then(|n| n.to_str()).ok_or(library::CHANGED)?;
        let guard = library::namespace_access(dir)?;
        let (occupied, _) = library::occupied_names(dir)?;
        if library::available_name(name, &occupied) != name || path.try_exists().map_err(|e| e.to_string())? {
            return Err(library::CHANGED.into());
        }
        Ok(guard)
    }

    pub(crate) fn start(path: &Path, device: Option<String>) -> Result<(), String> {
        let mut active = ACTIVE.lock().map_err(|_| "recorder poisoned")?;
        let reservation = reserve(path)?;
        recorder::start(path, device)?;
        *active = Some((path.to_owned(), reservation));
        Ok(())
    }

    pub(crate) fn stop() -> Result<PathBuf, String> {
        let mut active = ACTIVE.lock().map_err(|_| "recorder poisoned")?;
        let result = recorder::stop();
        *active = None;
        result
    }

    pub(crate) fn stop_only(path: &Path) -> Result<PathBuf, String> {
        let mut active = ACTIVE.lock().map_err(|_| "recorder poisoned")?;
        let result = recorder::stop_only(path);
        if active.as_ref().is_some_and(|(running, _)| running == path) {
            *active = None;
        }
        result
    }

    pub(crate) fn download_pack(dir: &Path, cb: &dyn Fn(serde_json::Value)) -> Result<serde_json::Value, String> {
        // Отказ по JSON-контракту каталога не должен оставлять следов в библиотеке (`.work`, замки).
        recorder::contract_denial()?;
        let _namespace = library::namespace_access(dir)?;
        // Both the neighbour copy and the verified download install the
        // same manifest. Check the whole set before either starts writing.
        for row in include_str!("voices/voice_pack.tsv").lines() {
            let (filename, _) = row.split_once('\t').ok_or("invalid voice pack manifest")?;
            let (stem, _) = filename.rsplit_once('.').ok_or("invalid voice pack filename")?;
            library::published(dir, stem)?;
            if let Some((base, ext)) = stem.rsplit_once('.') {
                if library::AUDIO_EXTS.contains(&ext.to_ascii_lowercase().as_str()) || ext.eq_ignore_ascii_case("words") {
                    library::published(dir, base)?;
                }
            }
        }
        recorder::download_pack(dir, cb)
    }
}
pub(crate) mod ref_pick;
mod ref_selection;
mod reference;
mod snapshot;
pub(crate) mod zip_plan;
mod transfer;
pub(crate) mod voxcpm_train;
pub(crate) mod voxcpm_adapter;
pub(crate) mod voxcpm_profile;
pub(crate) mod voxcpm_data;
pub(crate) mod voxcpm_process;
pub(crate) mod voxcpm_runs;
pub(crate) mod voxcpm_api;
mod voxcpm_ab;
pub(crate) mod voxcpm_apply;

#[cfg(test)]
pub(crate) use library::bind_project;
pub(crate) use library::{check_name, project_publication, publish_document, rename};

// Key calculation during package remapping must see the pinned references,
// without exposing them to other projects on concurrent threads.
type PinnedReferences = (std::path::PathBuf, std::collections::BTreeSet<String>);
thread_local! {
    static PINNED_LIBRARY: std::cell::RefCell<Option<PinnedReferences>> = const { std::cell::RefCell::new(None) };
    static LOOKUP_FAILURE: std::cell::RefCell<Option<Option<String>>> = const { std::cell::RefCell::new(None) };
}

// VoiceTag currently has an Option-only lookup. A package must not persist
// a missing-voice key if the synchronous calculation actually hit a conflict.
pub(crate) fn checked_voice_reads<T>(calculate: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    struct Restore(Option<Option<String>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            LOOKUP_FAILURE.set(self.0.take());
        }
    }
    let _restore = Restore(LOOKUP_FAILURE.replace(Some(None)));
    let outcome = calculate();
    match LOOKUP_FAILURE.take().flatten() {
        Some(error) => Err(error),
        None => outcome,
    }
}

pub(crate) fn with_pinned_references<T>(
    dir: &std::path::Path, installed: std::collections::BTreeSet<String>, calculate: impl FnOnce() -> T,
) -> T {
    struct Restore(Option<PinnedReferences>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PINNED_LIBRARY.set(self.0.take());
        }
    }
    let _restore = Restore(PINNED_LIBRARY.replace(Some((dir.to_owned(), installed))));
    calculate()
}

fn pinned_reference(dir: &std::path::Path, name: &str) -> bool {
    PINNED_LIBRARY.with_borrow(|pinned| pinned.as_ref().is_some_and(|(root, names)| root == dir && names.contains(name)))
}

// Keep the identity pinned through the caller's file open, not just lookup.
#[derive(Debug)]
pub(crate) struct VoiceAudio {
    path: std::path::PathBuf,
    _bundle: std::fs::File,
}

impl std::ops::Deref for VoiceAudio {
    type Target = std::path::Path;
    fn deref(&self) -> &Self::Target {
        &self.path
    }
}

impl AsRef<std::path::Path> for VoiceAudio {
    fn as_ref(&self) -> &std::path::Path {
        &self.path
    }
}

pub(crate) fn audio_path(dir: &std::path::Path, name: &str) -> Option<VoiceAudio> {
    lookup_result(lookup_audio(dir, name))
}

pub(crate) fn lookup_result<T>(result: Result<Option<T>, String>) -> Option<T> {
    match result {
        Ok(value) => value,
        Err(error) => {
            LOOKUP_FAILURE.with_borrow_mut(|scope| {
                if let Some(failure) = scope {
                    failure.get_or_insert_with(|| error.clone());
                }
            });
            tracing::warn!("voice lookup failed: {error}");
            None
        }
    }
}

pub(crate) fn lookup_audio(dir: &std::path::Path, name: &str) -> Result<Option<VoiceAudio>, String> {
    if library::check_name(name)? != name {
        return Err(t!("voices-bad-name"));
    }
    let lock = dir.join(library::WORK).join(format!("{name}.lock"));
    let existed = library::audio_path(dir, name).is_some();
    let bundle = if existed || lock.try_exists().map_err(|e| format!("{}: {e}", lock.display()))? {
        Some(library::read_lock(dir, name)?)
    } else {
        None
    };
    let Some(path) = library::audio_path(dir, name) else {
        for ext in library::AUDIO_EXTS {
            let path = dir.join(format!("{name}.{ext}"));
            if path.try_exists().map_err(|e| format!("{}: {e}", path.display()))? {
                return Err(library::CHANGED.into());
            }
        }
        if existed || (bundle.is_none() && lock.try_exists().map_err(|e| e.to_string())?) {
            return Err(library::CHANGED.into());
        }
        return Ok(None);
    };
    if !pinned_reference(dir, name) {
        library::published(dir, name)?;
    }
    Ok(Some(VoiceAudio { path, _bundle: bundle.ok_or(library::CHANGED)? }))
}

pub(crate) fn read_transcript(dir: &std::path::Path, name: &str) -> Option<String> {
    lookup_result(lookup_transcript(dir, name))
}

fn lookup_transcript(dir: &std::path::Path, name: &str) -> Result<Option<String>, String> {
    if pinned_reference(dir, name) {
        return snapshot::transcript(dir, name);
    }
    let visible = library::published(dir, name)?;
    let text = snapshot::transcript(dir, name)?;
    if visible.is_none() && library::published(dir, name)?.is_some() {
        return Err(library::CHANGED.into());
    }
    Ok(text)
}
pub(crate) fn prepare_reference(
    voices: &std::path::Path, name: &str, limit: f64, take: u32,
) -> Result<(std::path::PathBuf, Option<String>), String> {
    let _bundle = library::read_lock(voices, name)?;
    reference::prepare_reference(voices, name, limit, take)
}

pub(crate) fn audio_revision(path: &std::path::Path) -> Result<String, String> {
    library::audio_revision(path)
}

pub(crate) struct VoiceGeneration(snapshot::VoiceSnapshot);

impl VoiceGeneration {
    pub(crate) fn read(dir: &std::path::Path, name: &str) -> Result<Option<Self>, String> {
        let Some(_audio) = lookup_audio(dir, name)? else { return Ok(None) };
        snapshot::capture_in(dir, name, "current").map(|voice| Some(Self(voice)))
    }

    pub(crate) fn signature(&self) -> String {
        let voice = &self.0;
        let inputs = serde_json::to_vec(&(
            &voice.transcript, &voice.words, voice.card.rotate,
            voice.parent.as_ref().map(|parent| (&parent.name, &parent.revision)),
        )).expect("serializable voice inputs");
        format!("{}|{}|{}", voice.name, voice.audio_revision, blake3::hash(&inputs))
    }

    pub(crate) fn revision(&self) -> &str {
        &self.0.audio_revision
    }

    pub(crate) fn card(&self) -> &VoiceCard {
        &self.0.card
    }

    pub(crate) fn transcript(&self) -> Option<&str> {
        self.0.transcript.as_deref()
    }

    pub(crate) fn verify(&self, dir: &std::path::Path) -> Result<(), String> {
        if !snapshot::same_snapshot_in(dir, &self.0)? {
            return Err(library::CHANGED.into());
        }
        Ok(())
    }

    pub(crate) fn publication(&self, dir: &std::path::Path) -> Result<Vec<std::fs::File>, String> {
        let mut locks = vec![library::read_lock(dir, &self.0.name)?];
        if let Some(parent) = &self.0.parent {
            locks.push(library::read_lock(dir, &parent.name)?);
        }
        self.verify(dir)?;
        Ok(locks)
    }

    pub(crate) fn render(&self, dir: &std::path::Path, name: &str, limit: f64, n: u32) -> Result<RenderVoice, String> {
        if self.0.name != name {
            return Err(library::CHANGED.into());
        }
        let _locks = self.publication(dir)?;
        let voice = RenderVoice::capture_with(dir, name, Some((limit, n)), |private, _, limit, take| {
            reference::prepare_snapshot(private, &self.0, limit, take, || self.verify(dir))
        })?;
        if voice.snapshot.revision != self.0.revision || voice.recording_revision() != self.revision() {
            return Err(library::CHANGED.into());
        }
        self.verify(dir)?;
        Ok(voice)
    }
}

pub(crate) fn words_for_recording(
    dir: &std::path::Path, name: &str, revision: &str,
) -> Result<Option<Vec<ref_pick::Word>>, String> {
    let Some(_audio) = lookup_audio(dir, name)? else { return Ok(None) };
    let snapshot = snapshot::capture_in(dir, name, "current")?;
    if snapshot.audio_revision != revision {
        return Ok(None);
    }
    Ok(snapshot.words.clone())
}

pub(crate) fn hold_read_only(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
        options.share_mode(FILE_SHARE_READ).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path)
}

#[cfg(unix)]
pub(crate) fn unix_identity(file: &std::fs::File) -> std::io::Result<(u64, u64, i128)> {
    Ok(unix_stamp(&file.metadata()?))
}

#[cfg(unix)]
fn unix_stamp(meta: &std::fs::Metadata) -> (u64, u64, i128) {
    use std::os::unix::fs::MetadataExt;
    let change = i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec());
    (meta.dev(), meta.ino(), change)
}

// Windows denies writes and deletion while this handle is held. Unix readers
// must also check the original inode's change time and the reopened pathname.
pub(crate) struct RenderInput {
    file: std::fs::File,
    #[cfg(any(target_os = "linux", target_os = "freebsd", target_vendor = "apple"))]
    traversal: Vec<TraversalPin>,
    #[cfg(unix)]
    stamp: (u64, u64, i128),
    #[cfg(any(target_os = "linux", target_vendor = "apple", target_os = "freebsd"))]
    changes: std::fs::File,
    #[cfg(any(windows, target_vendor = "apple", target_os = "freebsd"))]
    _directories: Vec<std::fs::File>,
}

// On a search-only ancestor that cannot be watched through a readable
// descriptor, check the inode and change stamp through the route itself.
#[cfg(any(target_os = "linux", target_os = "freebsd", target_vendor = "apple"))]
struct TraversalPin {
    path: std::path::PathBuf,
    #[cfg(not(target_vendor = "apple"))]
    _directory: std::fs::File,
    stamp: (u64, u64, i128),
}

#[cfg(any(target_os = "linux", target_os = "freebsd", target_vendor = "apple"))]
impl TraversalPin {
    fn open(path: &std::path::Path, dev: u64, ino: u64) -> std::io::Result<Self> {
        #[cfg(not(target_vendor = "apple"))]
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(not(target_vendor = "apple"))]
        let directory = std::fs::File::options().read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW).open(path)?;
        #[cfg(not(target_vendor = "apple"))]
        let stamp = unix_identity(&directory)?;
        #[cfg(target_vendor = "apple")]
        let stamp = unix_stamp(&path.symlink_metadata()?);
        if (stamp.0, stamp.1) != (dev, ino) {
            return Err(std::io::Error::other(library::CHANGED));
        }
        Ok(Self {
            path: path.to_owned(), stamp,
            #[cfg(not(target_vendor = "apple"))]
            _directory: directory,
        })
    }

    fn verify(&self) -> std::io::Result<()> {
        if unix_stamp(&self.path.symlink_metadata()?) != self.stamp {
            return Err(std::io::Error::other(library::CHANGED));
        }
        Ok(())
    }
}

impl RenderInput {
    // IO_REPARSE_TAG_CLOUD and similar filters do not redirect pathname
    // lookup. Only name surrogates have a target for read_link to expand.
    #[cfg(any(windows, test))]
    pub(crate) fn name_surrogate(tag: u32) -> bool {
        tag & 0x2000_0000 != 0
    }

    #[cfg(windows)]
    fn redirects(file: &std::fs::File) -> Result<bool, String> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileAttributeTagInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_TAG_INFO,
        };
        let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
        // SAFETY: query the live, non-following handle with a matching output buffer.
        let ok = unsafe {
            GetFileInformationByHandleEx(file.as_raw_handle(), FileAttributeTagInfo,
                (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(), std::mem::size_of_val(&info) as u32)
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(Self::name_surrogate(info.ReparseTag))
    }

    pub(crate) fn file(&self) -> &std::fs::File {
        &self.file
    }

    #[cfg(windows)]
    pub(crate) fn route_handles(&self) -> &[std::fs::File] {
        &self._directories
    }

    // A link target may itself traverse links absent from both the supplied
    // and canonical path. Expand one hop at a time, retaining every node
    // traversed (even directories later left via "..").
    #[cfg(any(target_os = "linux", target_vendor = "apple", target_os = "freebsd"))]
    fn route(path: &std::path::Path) -> std::io::Result<Vec<(std::path::PathBuf, bool, u64, u64)>> {
        use std::os::unix::fs::MetadataExt;
        use std::path::{Component, PathBuf};
        let mut route = Vec::new();
        let mut pending = std::path::absolute(path)?;
        let mut links = 0;
        'resolve: loop {
            let mut current = PathBuf::new();
            let mut components = pending.components();
            while let Some(component) = components.next() {
                match component {
                    Component::CurDir => continue,
                    Component::ParentDir => {
                        current.pop();
                        continue;
                    }
                    _ => current.push(component.as_os_str()),
                }
                let meta = current.symlink_metadata()?;
                let link = meta.is_symlink();
                route.push((current.clone(), link, meta.dev(), meta.ino()));
                if link {
                    links += 1;
                    if links > 40 {
                        return Err(std::io::Error::other(library::CHANGED));
                    }
                    let target = std::fs::read_link(&current)?;
                    current.pop();
                    current.push(target);
                    if !components.as_path().as_os_str().is_empty() {
                        current.push(components.as_path());
                    }
                    pending = current;
                    continue 'resolve;
                }
            }
            return Ok(route);
        }
    }

    #[cfg(target_os = "linux")]
    fn watch(route: &[(std::path::PathBuf, bool, u64, u64)]) -> std::io::Result<(std::fs::File, Vec<TraversalPin>)> {
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::os::unix::ffi::OsStrExt;
        // SAFETY: on success the new descriptor is owned solely by changes.
        let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let changes = unsafe { std::fs::File::from_raw_fd(fd) };
        let mut traversal = Vec::new();
        for (index, (component, link, dev, ino)) in route.iter().enumerate() {
            let name = std::ffi::CString::new(component.as_os_str().as_bytes())?;
            let mut mask = libc::IN_MOVE_SELF | libc::IN_DELETE_SELF | libc::IN_DONT_FOLLOW;
            if index + 1 == route.len() || *link {
                mask |= libc::IN_MODIFY | libc::IN_ATTRIB;
            }
            // SAFETY: changes and the NUL-terminated pathname outlive the call.
            if unsafe { libc::inotify_add_watch(changes.as_raw_fd(), name.as_ptr(), mask) } < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() != std::io::ErrorKind::PermissionDenied || *link || index + 1 == route.len() {
                    return Err(error);
                }
                traversal.push(TraversalPin::open(component, *dev, *ino)?);
            }
        }
        Ok((changes, traversal))
    }

    pub(crate) fn open(path: &std::path::Path) -> Result<Self, String> {
        Self::open_route(path, false)
    }

    pub(crate) fn open_project_audio(path: &std::path::Path) -> Result<Self, String> {
        Self::open_route(path, true)
    }

    fn open_route(path: &std::path::Path, _project_audio: bool) -> Result<Self, String> {
        #[cfg(windows)]
        let directories = {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_TRAVERSE, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
            };
            // Pin from the root down. Opening the link itself is essential:
            // a handle to its target cannot prevent retargeting a junction.
            let mut absolute = std::path::absolute(path).map_err(|e| e.to_string())?;
            let mut directories = Vec::new();
            let mut links = 0;
            'resolve: loop {
                let route = absolute.clone();
                let parents: Vec<_> = route.ancestors().skip(1).collect();
                for parent in parents.into_iter().rev() {
                    // The project writer creates sibling files while the audio is
                    // pinned. Never share deletion or allow a junction to be retargeted.
                    let open_dir = |share| std::fs::File::options().read(true).access_mode(FILE_READ_ATTRIBUTES | FILE_TRAVERSE)
                        .share_mode(share)
                        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                        .open(parent).map_err(|e| format!("{}: {e}", parent.display()));
                    let mut dir = open_dir(if _project_audio { FILE_SHARE_READ | FILE_SHARE_WRITE } else { FILE_SHARE_READ })?;
                    if _project_audio && dir.metadata().map_err(|e| e.to_string())?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                        dir = open_dir(FILE_SHARE_READ)?;
                    }
                    let meta = dir.metadata().map_err(|e| e.to_string())?;
                    if meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY == 0 {
                        return Err(library::CHANGED.into());
                    }
                    let redirects = meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 && Self::redirects(&dir)?;
                    directories.push(dir);
                    if redirects {
                        links += 1;
                        if links > 40 {
                            return Err(library::CHANGED.into());
                        }
                        // Resolve only the pinned junction; canonicalizing the
                        // entire path would skip mutable links in its target.
                        let target = std::fs::read_link(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                        let suffix = route.strip_prefix(parent).map_err(|e| e.to_string())?;
                        let next = parent.parent().ok_or(library::CHANGED)?.join(target).join(suffix);
                        absolute = std::path::absolute(next).map_err(|e| e.to_string())?;
                        continue 'resolve;
                    }
                }
                if absolute.canonicalize().map_err(|e| e.to_string())? != path.canonicalize().map_err(|e| e.to_string())? {
                    return Err(library::CHANGED.into());
                }
                break;
            }
            directories
        };
        #[cfg(any(target_os = "linux", target_vendor = "apple", target_os = "freebsd"))]
        let route = Self::route(path).map_err(|e| e.to_string())?;
        #[cfg(target_os = "linux")]
        let (changes, traversal) = Self::watch(&route).map_err(|e| e.to_string())?;
        let file = hold_read_only(path).map_err(|e| e.to_string())?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if file.metadata().map_err(|e| e.to_string())?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                && Self::redirects(&file)? {
                return Err(library::CHANGED.into());
            }
        }
        #[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
        let mut traversal = Vec::new();
        #[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
        let (changes, directories) = {
            use std::os::fd::{AsRawFd, FromRawFd};
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
            // SAFETY: own the new event queue until all watches are released.
            let fd = unsafe { libc::kqueue() };
            if fd < 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let queue = unsafe { std::fs::File::from_raw_fd(fd) };
            let mut directories = Vec::new();
            for (parent, link, dev, ino) in route.iter().take(route.len().saturating_sub(1)) {
                let mut options = std::fs::File::options();
                options.read(true);
                if *link {
                    // Watch the link vnode itself, not the directory it currently names.
                    #[cfg(target_os = "freebsd")]
                    options.custom_flags(libc::O_PATH | libc::O_NOFOLLOW);
                    #[cfg(target_vendor = "apple")]
                    options.custom_flags(libc::O_SYMLINK);
                } else {
                    #[cfg(target_vendor = "apple")]
                    options.custom_flags(libc::O_EVTONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW);
                    #[cfg(target_os = "freebsd")]
                    options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
                }
                let dir = match options.open(parent) {
                    Ok(dir) => dir,
                    Err(error) if !*link && error.kind() == std::io::ErrorKind::PermissionDenied => {
                        traversal.push(TraversalPin::open(parent, *dev, *ino).map_err(|e| e.to_string())?);
                        continue;
                    }
                    Err(error) => return Err(error.to_string()),
                };
                let meta = dir.metadata().map_err(|e| e.to_string())?;
                if meta.dev() != *dev || meta.ino() != *ino || meta.is_symlink() != *link {
                    return Err(library::CHANGED.into());
                }
                // Directory ctime alone also changes on ordinary cache writes.
                // SAFETY: a zeroed kevent has no data pointers or extension flags.
                let mut change: libc::kevent = unsafe { std::mem::zeroed() };
                change.ident = dir.as_raw_fd() as _;
                change.filter = libc::EVFILT_VNODE;
                change.flags = libc::EV_ADD | libc::EV_CLEAR;
                change.fflags = libc::NOTE_RENAME | libc::NOTE_DELETE;
                // SAFETY: one input event, no output buffer. Keep dir open for the watch.
                if unsafe { libc::kevent(fd, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) } < 0 {
                    return Err(std::io::Error::last_os_error().to_string());
                }
                directories.push(dir);
            }
            (queue, directories)
        };
        #[cfg(any(target_os = "linux", target_vendor = "apple", target_os = "freebsd"))]
        if Self::route(path).map_err(|e| e.to_string())? != route {
            return Err(library::CHANGED.into());
        }
        Ok(Self {
            #[cfg(any(target_os = "linux", target_os = "freebsd", target_vendor = "apple"))]
            traversal,
            #[cfg(any(windows, target_vendor = "apple", target_os = "freebsd"))]
            _directories: directories,
            #[cfg(any(target_os = "linux", target_vendor = "apple", target_os = "freebsd"))]
            changes,
            #[cfg(unix)]
            stamp: unix_identity(&file).map_err(|e| e.to_string())?,
            file,
        })
    }

    pub(crate) fn verify(&self, path: &std::path::Path) -> Result<(), String> {
        #[cfg(any(target_os = "linux", target_os = "freebsd", target_vendor = "apple"))]
        for pin in &self.traversal {
            pin.verify().map_err(|e| e.to_string())?;
        }
        #[cfg(unix)]
        {
            let current = hold_read_only(path).map_err(|e| e.to_string())?;
            if unix_identity(&current).map_err(|e| e.to_string())? != self.stamp
                || unix_identity(&self.file).map_err(|e| e.to_string())? != self.stamp
            {
                return Err(library::CHANGED.into());
            }
        }
        #[cfg(not(unix))]
        if !self.file.metadata().map_err(|e| e.to_string())?.is_file() || !path.is_file() {
            return Err(library::CHANGED.into());
        }
        #[cfg(any(target_os = "linux", target_vendor = "apple", target_os = "freebsd"))]
        {
            use std::os::fd::AsRawFd;
            let mut fd = libc::pollfd { fd: self.changes.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one initialized pollfd; don't drain the stream. Any event
            // (including queue overflow) invalidates every later check too.
            match unsafe { libc::poll(&mut fd, 1, 0) } {
                0 => {}
                -1 => return Err(std::io::Error::last_os_error().to_string()),
                _ => return Err(library::CHANGED.into()),
            }
        }
        Ok(())
    }
}

struct RenderPiece {
    recording: std::rc::Rc<RenderInput>,
    receipt_hash: std::cell::OnceCell<String>,
    limit: f64,
    turn: u32,
    path: std::path::PathBuf,
    revision: String,
    text: Option<String>,
}

#[derive(Clone)]
pub(crate) struct RenderVoice {
    // Release the recording handle before deleting the snapshot on Windows.
    piece: Option<std::rc::Rc<RenderPiece>>,
    snapshot: std::rc::Rc<library::Snapshot>,
    recording: String,
    evidence: CardEvidence,
}

#[derive(Clone, Copy, PartialEq)]
enum CardEvidence {
    Download,
    Declaration,
    MismatchedAudio,
}

// A download receipt binds the card and the recording, not the transcript or
// derived timings used for this particular render. Compare the immutable copies.
fn card_evidence(
    dir: &std::path::Path, name: &str, snapshot: &library::Snapshot, receipt_hash: &std::cell::OnceCell<String>,
) -> Result<CardEvidence, String> {
    use sha2::{Digest, Sha256};
    use std::path::Path;
    use CardEvidence::*;
    if snapshot.card.source_revision.is_none() && snapshot.card.license.trim().is_empty() {
        return Ok(Declaration);
    }
    let audio = match receipt_hash.get() {
        Some(hash) => hash,
        None => {
            let hash = crate::setup::sha256_file(&snapshot.audio, &|| false).map_err(|e| e.to_string())?
                .ok_or_else(|| "SHA-256 cancelled".to_string())?;
            receipt_hash.get_or_init(|| hash)
        }
    };
    let bytes = std::fs::read(snapshot.audio.with_extension("json")).map_err(|e| e.to_string())?;
    if serde_json::from_slice::<VoiceCard>(&bytes).map_err(|e| e.to_string())? != snapshot.card {
        return Err(library::CHANGED.into());
    }
    let card_hash = |data: &[u8]| Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect::<String>();
    let card = card_hash(&bytes);
    // save_transcript rewrites the card with just this flag changed. Rebuild
    // the exact write_card bytes, not a projection omitting attribution fields.
    let before_transcription = if snapshot.card.transcript_auto {
        let mut original = snapshot.card.clone();
        original.transcript_auto = false;
        let bytes = serde_json::to_vec_pretty(&original).map_err(|e| e.to_string())?;
        Some(card_hash(&bytes))
    } else {
        None
    };
    let Some(ext) = snapshot.audio.extension().and_then(|e| e.to_str()) else { return Ok(Declaration) };
    let compare = |path: &Path| -> std::io::Result<Option<(bool, bool)>> {
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { return Ok(None) };
        let meta = std::fs::symlink_metadata(path)?;
        if !meta.is_file() || meta.len() > 16_384 {
            return Ok(None);
        }
        let bytes = std::fs::read(path)?;
        let Ok(proof) = serde_json::from_slice::<std::collections::BTreeMap<String, String>>(&bytes)
            else { return Ok(None) };
        let same_card = proof.get(&format!("{stem}.json")).is_some_and(|hash| {
            hash == &card || before_transcription.as_ref() == Some(hash)
        });
        let same_audio = proof.get(&format!("{stem}.{ext}")) == Some(audio);
        Ok(Some((same_audio, same_card)))
    };
    let work = dir.join(library::WORK);
    let receipt = work.join(format!("{name}.snapshot"));
    // Receipts are optional evidence, not inputs to synthesis. A concurrent
    // publication can move a receipt between enumeration and opening it.
    let unavailable = |error: std::io::Error| {
        tracing::warn!("voice download evidence unavailable: {:?}", error.kind());
    };
    let named = match compare(&receipt) {
        Ok(found) => found,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            unavailable(e);
            None
        }
    };
    if named == Some((true, true)) {
        return Ok(Download);
    }
    // An exact pair wins. Otherwise a receipt identifying this card on
    // different audio outweighs a receipt for the audio with another card.
    // A name alone can be stale after a rename.
    let mut mismatched_card = named == Some((false, true));
    let mut matching_audio = named == Some((true, false));
    let stale_name = named == Some((false, false)) && snapshot.card.source_revision.is_some();
    let resolve = |mismatch, matched: bool| {
        if mismatch || (stale_name && !matched) { MismatchedAudio } else { Declaration }
    };
    let entries = match std::fs::read_dir(work) {
        Ok(entries) => entries,
        Err(e) => {
            unavailable(e);
            return Ok(resolve(mismatched_card, matching_audio));
        }
    };
    for entry in entries {
        let path = match entry {
            Ok(entry) => entry.path(),
            Err(e) => {
                unavailable(e);
                continue;
            }
        };
        if path != receipt && path.extension().is_some_and(|ext| ext == "snapshot") {
            match compare(&path) {
                Ok(Some((true, true))) => return Ok(Download),
                Ok(Some((true, false))) => matching_audio = true,
                Ok(Some((false, true))) => mismatched_card = true,
                Err(e) => unavailable(e),
                _ => {}
            }
        }
    }
    Ok(resolve(mismatched_card, matching_audio))
}

#[cfg(test)]
#[test]
pub(crate) fn receipt_cannot_validate_a_different_parsed_card() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    std::fs::write(dir.join("A.wav"), b"voice").unwrap();
    let card = VoiceCard {
        source_revision: Some("a".repeat(40)), license: "CC-BY-4.0".into(), ..Default::default()
    };
    write_card(dir, "A", &card).unwrap();
    let mut snapshot = library::Snapshot::capture(dir, "A", None).unwrap();
    let mut proof = std::collections::BTreeMap::new();
    for file in ["A.wav", "A.json"] {
        proof.insert(file, crate::setup::sha256_file(&dir.join(file), &|| false).unwrap().unwrap());
    }
    std::fs::write(dir.join(library::WORK).join("A.snapshot"), serde_json::to_vec(&proof).unwrap()).unwrap();
    let hash = std::cell::OnceCell::new();
    assert!(card_evidence(dir, "A", &snapshot, &hash).unwrap() == CardEvidence::Download);
    snapshot.card.license = "CC-BY-NC-4.0".into();
    assert!(card_evidence(dir, "A", &snapshot, &hash).is_err());
}

#[cfg(test)]
thread_local! {
    pub(crate) static LIVE_REVISION_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl RenderVoice {
    pub(crate) fn for_synthesis(
        paths: &VoicePaths, name: &str, lang: &str, limit: f64, n: u32,
        prepare: impl Fn(&std::path::Path, &str, f64, u32) -> Result<(std::path::PathBuf, Option<String>), String>,
    ) -> Result<Self, String> {
        let live = Self::ensure_inputs(paths, name, lang, limit)?;
        Self::capture_locked(&paths.voices_dir, name, Some((limit, n)), prepare, live)
    }

    pub(crate) fn ensure_inputs(paths: &VoicePaths, name: &str, lang: &str, limit: f64) -> Result<std::fs::File, String> {
        let dir = &paths.voices_dir;
        let mut live = library::read_lock(dir, name)?;
        if lookup_transcript(dir, name)?.is_none() {
            drop(live);
            transcribe_in(paths, name, lang, &|_| {})?;
            live = library::read_lock(dir, name)?;
        }
        // Timing generation takes its own revision and commits under an exclusive lock.
        // A short recording legitimately has no alignment to publish.
        let needs_words = || -> Result<bool, String> {
            if snapshot::words(dir, name)?.is_some() {
                return Ok(false);
            }
            let audio = library::audio_path(dir, name).ok_or(library::CHANGED)?;
            Ok(crate::audio::media::duration(&audio)? > limit + 0.5)
        };
        if needs_words()? {
            drop(live);
            #[cfg(test)]
            LIVE_REVISION_READS.set(LIVE_REVISION_READS.get() + 1);
            ensure_words(paths, name, limit)?;
            live = library::read_lock(dir, name)?;
            if needs_words()? {
                return Err(library::CHANGED.into());
            }
        }
        if lookup_transcript(dir, name)?.is_none() {
            return Err(library::CHANGED.into());
        }
        Ok(live)
    }

    #[cfg(test)]
    pub(crate) fn capture(dir: &std::path::Path, name: &str) -> Result<Self, String> {
        Self::capture_with(dir, name, None, prepare_reference)
    }

    pub(crate) fn capture_with(
        dir: &std::path::Path, name: &str, request: Option<(f64, u32)>,
        prepare: impl Fn(&std::path::Path, &str, f64, u32) -> Result<(std::path::PathBuf, Option<String>), String>,
    ) -> Result<Self, String> {
        Self::capture_locked(dir, name, request, prepare, library::read_lock(dir, name)?)
    }

    fn capture_locked(
        dir: &std::path::Path, name: &str, request: Option<(f64, u32)>,
        prepare: impl Fn(&std::path::Path, &str, f64, u32) -> Result<(std::path::PathBuf, Option<String>), String>,
        _live_bundle: std::fs::File,
    ) -> Result<Self, String> {
        // Only overlapping renders share a private bundle. Idle workers
        // must not retain recordings, transcripts or cards after deletion.
        type Bundle = (std::path::PathBuf, std::rc::Weak<library::Snapshot>, String, Option<std::rc::Weak<RenderPiece>>);
        thread_local! {
            static BUNDLES: std::cell::RefCell<std::collections::VecDeque<Bundle>>
                = const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
        }
        // A writer may have removed just the sidecars. The revision itself
        // cannot distinguish that interval from an intentionally bare voice.
        #[cfg(test)]
        LIVE_REVISION_READS.set(LIVE_REVISION_READS.get() + 1);
        let revision = library::voice_revision(dir, name)?;
        let turn = |snapshot: &library::Snapshot, n: u32| if snapshot.card.rotate { n } else { 0 };
        let cached = BUNDLES.with_borrow_mut(|bundles| {
            bundles.retain(|(_, snapshot, _, _)| snapshot.strong_count() != 0);
            let i = bundles.iter().position(|(root, snapshot, _, piece)| {
                let Some(snapshot) = snapshot.upgrade() else { return false };
                root == dir && snapshot.revision == revision && match (piece, request) {
                    (None, None) => true,
                    (Some(piece), Some((limit, n))) => piece.upgrade().is_some_and(|piece| {
                        piece.limit == limit && piece.turn == turn(&snapshot, n)
                    }),
                    _ => false,
                }
            })?;
            let (_, snapshot, recording, piece) = bundles.remove(i)?;
            Some(Self {
                snapshot: snapshot.upgrade()?, recording, piece: piece.and_then(|p| p.upgrade()),
                evidence: CardEvidence::Declaration,
            })
        });
        let (mut voice, guard) = match cached {
            Some(voice) if voice.intact(name)? => {
                let guard = match &voice.piece {
                    Some(piece) => piece.recording.clone(),
                    None => std::rc::Rc::new(RenderInput::open(voice.audio())?),
                };
                (voice, guard)
            }
            _ => {
                let snapshot = std::rc::Rc::new(library::Snapshot::capture(dir, name, Some(&revision))?);
                let guard = std::rc::Rc::new(RenderInput::open(&snapshot.audio)?);
                let source = snapshot.audio.parent().expect("voice snapshot directory");
                if library::voice_revision(source, name)? != snapshot.revision {
                    return Err(library::CHANGED.into());
                }
                let piece = if let Some((limit, n)) = request {
                    // prepare_reference publishes by filename. Establish the
                    // expected deterministic cut in a separate empty cache
                    // before the render path is published, not by trusting
                    // whatever occupies that path on the first read.
                    let proof = library::Snapshot::capture(source, name, Some(&revision))?;
                    let proof_dir = proof.audio.parent().expect("independent snapshot directory");
                    let proof_input = RenderInput::open(&proof.audio)?;
                    if library::voice_revision(proof_dir, name)? != revision {
                        return Err(library::CHANGED.into());
                    }
                    let (expected, words) = prepare(proof_dir, name, limit, n)?;
                    let expected_guard = RenderInput::open(&expected)?;
                    let expected_revision = audio_revision(&expected)?;
                    proof_input.verify(&proof.audio)?;
                    let (path, text) = prepare(source, name, limit, n)?;
                    let piece_guard = RenderInput::open(&path)?;
                    if !expected.starts_with(proof_dir) || !path.starts_with(source) || path.starts_with(proof_dir)
                        || text != words || audio_revision(&path)? != expected_revision
                        || library::voice_revision(proof_dir, name)? != revision
                    {
                        return Err(library::CHANGED.into());
                    }
                    expected_guard.verify(&expected)?;
                    piece_guard.verify(&path)?;
                    if library::voice_revision(source, name)? != revision {
                        return Err(library::CHANGED.into());
                    }
                    Some(std::rc::Rc::new(RenderPiece {
                        recording: guard.clone(), receipt_hash: std::cell::OnceCell::new(),
                        limit, turn: turn(&snapshot, n), revision: expected_revision, path, text,
                    }))
                } else {
                    None
                };
                let recording = audio_revision(&snapshot.audio)?;
                (Self { snapshot, recording, piece, evidence: CardEvidence::Declaration }, guard)
            }
        };
        let uncached = std::cell::OnceCell::new();
        let hash = voice.piece.as_ref().map_or(&uncached, |piece| &piece.receipt_hash);
        voice.evidence = card_evidence(dir, name, &voice.snapshot, hash)?;
        voice.verify(name)?;
        guard.verify(voice.audio())?;
        BUNDLES.with_borrow_mut(|bundles| {
            bundles.push_front((dir.to_owned(), std::rc::Rc::downgrade(&voice.snapshot),
                voice.recording.clone(), voice.piece.as_ref().map(std::rc::Rc::downgrade)));
            bundles.truncate(4);
        });
        Ok(voice)
    }

    fn intact(&self, name: &str) -> Result<bool, String> {
        if let Some(piece) = &self.piece {
            // The card and transcript were captured by value before admission.
            // Only the guarded recording and the prepared path are reused.
            if self.audio().file_stem().and_then(|s| s.to_str()) != Some(name) {
                return Ok(false);
            }
            piece.recording.verify(self.audio())?;
            if piece.path == self.audio() {
                return Ok(piece.revision == self.recording);
            }
            let meta = match std::fs::symlink_metadata(&piece.path) {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(e.to_string()),
            };
            return Ok(meta.is_file() && audio_revision(&piece.path)? == piece.revision);
        }
        let source = self.audio().parent().expect("voice snapshot directory");
        Ok(library::voice_revision(source, name)? == self.snapshot.revision)
    }

    pub(crate) fn piece(&self) -> (std::path::PathBuf, Option<String>) {
        let piece = self.piece.as_ref().expect("requested a prepared voice");
        (piece.path.clone(), piece.text.clone())
    }

    pub(crate) fn piece_revision(&self) -> &str {
        &self.piece.as_ref().expect("requested a prepared voice").revision
    }

    pub(crate) fn verify(&self, name: &str) -> Result<(), String> {
        if !self.intact(name)? {
            return Err(library::CHANGED.into());
        }
        Ok(())
    }

    pub(crate) fn audio(&self) -> &std::path::Path {
        &self.snapshot.audio
    }

    pub(crate) fn recording_revision(&self) -> &str {
        &self.recording
    }

    pub(crate) fn confirmed_revision(&self) -> Option<&str> {
        self.snapshot.card.source_revision.as_deref().filter(|_| self.evidence == CardEvidence::Download)
    }

    pub(crate) fn terms(&self) -> Option<(&str, bool)> {
        let license = self.snapshot.card.license.trim();
        (!license.is_empty() && self.evidence != CardEvidence::MismatchedAudio)
            .then_some((license, self.evidence == CardEvidence::Declaration))
    }
}

pub(crate) use jobs::{ensure_words, transcribe_in, VoicePaths};
pub(crate) use ref_selection::SelectionPlan;

use library::read_lock;

pub(crate) use library::{
    default_voice, free_name, guess_card, level_recording as level_voice, list, sanitize,
    publish_card as write_card, write_transcript, write_words, Voice, VoiceCard,
    AGES, GENDERS,
};

// Listening borrows the returned name for both sidecars before serializing it.
#[derive(serde::Serialize)]
#[serde(transparent)]
pub(crate) struct ImportedVoice {
    name: String,
    #[serde(skip)]
    _namespace: std::fs::File,
}

impl std::ops::Deref for ImportedVoice {
    type Target = str;
    fn deref(&self) -> &str {
        &self.name
    }
}

pub(crate) fn import_audio(
    dir: &std::path::Path, base: &str, src: &std::path::Path, card: VoiceCard,
) -> Result<ImportedVoice, String> {
    let namespace = library::namespace_access(dir)?;
    let name = library::import_audio(dir, base, src, card)?;
    Ok(ImportedVoice { name, _namespace: namespace })
}

pub(crate) fn import_listening_reference(
    dir: &std::path::Path, base: &str, src: &std::path::Path, card: &VoiceCard,
    text: &str, words: &[ref_pick::Word],
) -> Result<ImportedVoice, String> {
    let namespace = library::namespace_access(dir)?;
    let name = namespace::allocate(dir, base, &library::occupied_names(dir)?.0)?;
    let work = tempfile::tempdir_in(dir.join(library::WORK)).map_err(|e| e.to_string())?;
    let stage = work.path();
    library::normalize_reference(src, &stage.join(format!("{name}.wav")))?;
    library::write_card(stage, &name, card)?;
    library::write_transcript(stage, &name, text)?;
    library::write_words(stage, &name, words)?;
    let files = ["json", "txt", "words.json", "wav"].into_iter().map(|ext| {
        let file = std::fs::File::open(stage.join(format!("{name}.{ext}"))).map_err(|e| e.to_string())?;
        let size = file.metadata().map_err(|e| e.to_string())?.len();
        Ok((ext, file, size))
    });
    let import = library::prepare_import(dir, &name, files)?;
    library::commit_imports(dir, vec![import], |_| Ok(()))?;
    Ok(ImportedVoice { name, _namespace: namespace })
}

pub(crate) mod http {
    pub(crate) use super::transfer::assistant::{suggest, Suggestions};
    pub(crate) use super::exact_copies::exact_copies;
    pub(crate) use super::api::{
        approvals,
        asr_options, clean, commit_voice_archive, delete, denoise, design, design_keep, design_sample, enqueue, export, export_zip, import,
        import_zip_with, prepare_voice_archive, PreparedVoiceArchive,
        import_zip_route, level, list, listing, photo, ref_apply, ref_candidates, ref_select, rename, restore, sample, set_card, set_photo, set_transcript,
        transcribe, transfer, transfer_keep, transfer_sample, transfer_reference, reference_audio, References,
    };
    #[allow(unused_imports)]
    pub(crate) use super::api::import_zip_mapped;
}

pub(crate) mod matching {
    pub(crate) use super::profiles::{forget, listing, remember, Paths, Speaker, MAX_SECS, MIN_SECS};

    pub(crate) fn matches(p: &Paths, speakers: &[Speaker<'_>]) -> Result<serde_json::Value, String> {
        // Keep the listed names stable until voice_print has finished conversion.
        let _moves = super::library::read_lock(&p.voices_dir, super::library::BUNDLE_MOVES)?;
        super::profiles::matches(p, speakers)
    }
}

#[cfg(test)]
pub(crate) use library::{get, read_words};

#[cfg(test)]
pub(crate) use api::sample_response;

#[cfg(test)]
pub(crate) fn auto_transcript(dir: &std::path::Path, name: &str, text: &str) -> Result<(), String> {
    library::commit_transcript(dir, name, &library::voice_revision(dir, name)?, text, None, true)
}
