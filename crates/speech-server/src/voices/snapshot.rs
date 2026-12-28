use super::{library::{self, VoiceCard, CHANGED}, namespace, ref_pick::Word, RenderInput, VoicePaths};
use std::{
    fs::{self, File},
    io::{self, Read, Seek},
    path::{Path, PathBuf},
};

type Identity = (u64, u64, i128);

#[cfg(windows)]
fn identity(file: &File) -> io::Result<Identity> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, GetFileInformationByHandleEx, FileBasicInfo,
        BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FILE_ATTRIBUTE_REPARSE_POINT,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: both buffers match the requested information and the handle stays live.
    unsafe {
        if GetFileInformationByHandle(file.as_raw_handle(), &mut info) == 0
            || GetFileInformationByHandleEx(file.as_raw_handle(), FileBasicInfo,
                (&mut basic as *mut FILE_BASIC_INFO).cast(), std::mem::size_of_val(&basic) as u32) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || info.nNumberOfLinks != 1 {
        return Err(io::Error::other(CHANGED));
    }
    Ok((info.dwVolumeSerialNumber.into(),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow), basic.ChangeTime.into()))
}

#[cfg(unix)]
fn identity(file: &File) -> io::Result<Identity> {
    use std::os::unix::fs::MetadataExt;
    if file.metadata()?.nlink() != 1 {
        return Err(io::Error::other(CHANGED));
    }
    super::unix_identity(file)
}

struct Pin {
    path: PathBuf,
    file: File,
    // Identity of the public entry, even when file is a private sidecar copy.
    id: Identity,
}

impl Pin {
    fn open(path: &Path) -> Result<Option<Self>, String> {
        let failure = |e: io::Error| format!("{}: {e}", path.display());
        let mut options = File::options();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = match options.open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failure(e)),
        };
        if !file.metadata().map_err(failure)?.is_file() {
            return Err(CHANGED.into());
        }
        let id = identity(&file).map_err(failure)?;
        Ok(Some(Self { path: path.into(), file, id }))
    }

    fn matches(&self) -> Result<bool, String> {
        if !self.path.try_exists().map_err(|e| e.to_string())? {
            return Ok(false);
        }
        if !Self::open(&self.path)?.is_some_and(|now| now.id == self.id) {
            return Ok(false);
        }
        #[cfg(unix)]
        if identity(&self.file).map_err(|e| e.to_string())? != self.id {
            return Ok(false);
        }
        Ok(true)
    }

    #[cfg(windows)]
    fn freeze_sidecar(&mut self) -> Result<(), String> {
        // MoveFileEx cannot atomically replace an open destination even with
        // FILE_SHARE_DELETE. RenderInput still protects the source during this copy.
        let mut private = tempfile::tempfile().map_err(|e| e.to_string())?;
        io::copy(&mut self.file, &mut private).map_err(|e| format!("{}: {e}", self.path.display()))?;
        private.rewind().map_err(|e| e.to_string())?;
        let mut hash = blake3::Hasher::new();
        hash.update_reader(&private).map_err(|e| e.to_string())?;
        if hash.finalize().to_hex().as_str() != library::audio_revision(&self.path)? {
            return Err(CHANGED.into());
        }
        private.rewind().map_err(|e| e.to_string())?;
        self.file = private;
        Ok(())
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        (&self.file).read_to_end(&mut bytes).map_err(|e| format!("{}: {e}", self.path.display()))?;
        if blake3::hash(&bytes).to_hex().as_str() != library::audio_revision(&self.path)? {
            return Err(CHANGED.into());
        }
        Ok(bytes)
    }
}

struct Sidecars {
    texts: Vec<Pin>,
    card: Option<Pin>,
    words: Option<Pin>,
}

impl Sidecars {
    fn open(dir: &Path, name: &str) -> Result<Self, String> {
        let mut texts = Vec::new();
        for path in library::transcript_files(dir, name)? {
            texts.push(Pin::open(&path)?.ok_or(CHANGED)?);
        }
        Ok(Self {
            texts,
            card: Pin::open(&dir.join(format!("{name}.json")))?,
            words: Pin::open(&dir.join(format!("{name}.words.json")))?,
        })
    }

    fn read(&self, name: &str) -> Result<(VoiceCard, Option<String>), String> {
        let card = match &self.card {
            Some(pin) => serde_json::from_slice(&pin.bytes()?).map_err(|e| format!("{}: {e}", pin.path.display()))?,
            None => library::guess_card(name),
        };
        let transcript = self.texts.first().map(|pin| {
            String::from_utf8(pin.bytes()?).map(|s| s.trim().to_owned())
                .map_err(|e| format!("{}: {e}", pin.path.display()))
        }).transpose()?;
        Ok((card, transcript))
    }

    fn matches(&self, dir: &Path, name: &str) -> Result<bool, String> {
        let paths = library::transcript_files(dir, name)?;
        if paths.iter().ne(self.texts.iter().map(|pin| &pin.path)) {
            return Ok(false);
        }
        for pin in &self.texts {
            if !pin.matches()? {
                return Ok(false);
            }
        }
        for (pin, ext) in [(&self.card, "json"), (&self.words, "words.json")] {
            match pin {
                Some(pin) if !pin.matches()? => return Ok(false),
                None if Pin::open(&dir.join(format!("{name}.{ext}")))?.is_some() => return Ok(false),
                _ => {}
            }
        }
        Ok(true)
    }
}

pub(super) fn summary(dir: &Path, name: &str, audio: &Path) -> Result<(u64, VoiceCard, Option<String>), String> {
    namespace::access(dir, name)?;
    let audio = Pin::open(audio)?.ok_or(CHANGED)?;
    let size = audio.file.metadata().map_err(|e| e.to_string())?.len();
    let sidecars = Sidecars::open(dir, name)?;
    let (card, text) = sidecars.read(name)?;
    if !audio.matches()? || !sidecars.matches(dir, name)? {
        return Err(CHANGED.into());
    }
    Ok((size, card, text.filter(|s| !s.is_empty())))
}

pub(super) struct Bundle {
    pub(super) name: String,
    pub(super) revision: String,
    pub(super) audio_revision: String,
    pub(super) card: VoiceCard,
    pub(super) transcript: Option<String>,
    pub(super) words: Option<Vec<Word>>,
    audio: Pin,
    sidecars: Sidecars,
}

impl Bundle {
    fn open(dir: &Path, name: &str, guards: &mut Vec<(PathBuf, RenderInput)>) -> Result<Self, String> {
        let path = library::audio_path(dir, name).ok_or(CHANGED)?;
        let audio = Pin::open(&path)?.ok_or(CHANGED)?;
        let sidecars = Sidecars::open(dir, name)?;
        for pin in std::iter::once(&audio).chain(&sidecars.texts).chain(&sidecars.card).chain(&sidecars.words) {
            let guard = RenderInput::open(&pin.path)?;
            if identity(guard.file()).map_err(|e| e.to_string())? != pin.id {
                return Err(CHANGED.into());
            }
            guards.push((pin.path.clone(), guard));
        }
        #[cfg(windows)]
        let sidecars = {
            let mut sidecars = sidecars;
            for pin in sidecars.texts.iter_mut().chain(&mut sidecars.card).chain(&mut sidecars.words) {
                pin.freeze_sidecar()?;
            }
            sidecars
        };
        let (card, transcript) = sidecars.read(name)?;
        let words = sidecars.words.as_ref().map(|pin| {
            serde_json::from_slice(&pin.bytes()?).map_err(|e| format!("{}: {e}", pin.path.display()))
        }).transpose()?;
        let mut hash = blake3::Hasher::new();
        hash.update_reader(&audio.file).map_err(|e| e.to_string())?;
        let audio_revision = hash.finalize().to_hex().to_string();
        let (revision, live_audio) = library::bundle_revisions(dir, name)?;
        if audio_revision != live_audio {
            return Err(CHANGED.into());
        }
        Ok(Self { name: name.into(), revision, audio_revision, card, transcript, words, audio, sidecars })
    }

    fn matches(&self, dir: &Path) -> Result<bool, String> {
        Ok(self.audio.path.parent() == Some(dir) && self.audio.matches()?
            && self.sidecars.matches(dir, &self.name)?
            && library::installed_revision(dir, &self.name)? == self.revision
            && self.sidecars.matches(dir, &self.name)? && self.audio.matches()?)
    }
}

pub(super) struct VoiceSnapshot {
    pub(super) source: &'static str,
    pub(super) parent: Option<Bundle>,
    selected: Bundle,
    current: Option<Bundle>,
    marked: Vec<(String, bool)>,
}

impl std::ops::Deref for VoiceSnapshot {
    type Target = Bundle;
    fn deref(&self) -> &Bundle {
        &self.selected
    }
}

pub(super) struct FrozenAudio {
    pub(super) path: PathBuf,
    input: RenderInput,
    _work: tempfile::TempDir,
}

impl FrozenAudio {
    pub(super) fn verify(&self) -> Result<(), String> {
        self.input.verify(&self.path)
    }
}

impl VoiceSnapshot {
    pub(super) fn freeze_audio(&self) -> Result<FrozenAudio, String> {
        let work = tempfile::tempdir().map_err(|e| e.to_string())?;
        let path = work.path().join(self.audio.path.file_name().ok_or(CHANGED)?);
        let mut output = File::create_new(&path).map_err(|e| e.to_string())?;
        let mut source = &self.audio.file;
        source.rewind().map_err(|e| e.to_string())?;
        io::copy(&mut source, &mut output).map_err(|e| e.to_string())?;
        drop(output);
        let input = RenderInput::open(&path)?;
        if library::audio_revision(&path)? != self.audio_revision {
            return Err(CHANGED.into());
        }
        input.verify(&path)?;
        Ok(FrozenAudio { path, input, _work: work })
    }
}

fn check_folders(dir: &Path) -> Result<(), String> {
    for folder in [dir.to_owned(), dir.join(".originals")] {
        match folder.symlink_metadata() {
            Ok(meta) if meta.is_dir() => {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if meta.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                        return Err(CHANGED.into());
                    }
                }
            }
            Ok(_) => return Err(CHANGED.into()),
            Err(e) if folder != dir && e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", folder.display())),
        }
    }
    Ok(())
}

// The caller owns namespace protection. Never take the bundle lock again here.
pub(super) fn capture(p: &VoicePaths, name: &str, source: &str) -> Result<VoiceSnapshot, String> {
    capture_in(&p.voices_dir, name, source)
}

pub(super) fn capture_in(dir: &Path, name: &str, source: &str) -> Result<VoiceSnapshot, String> {
    let source = match source {
        "current" => "current",
        "original" => "original",
        _ => return Err(t!("voice-ref-invalid")),
    };
    if library::check_name(name)? != name || namespace::pending(dir, name)? {
        return Err(CHANGED.into());
    }
    check_folders(dir)?;
    let hint = Pin::open(&dir.join(format!("{name}.json")))?;
    let parent_name = match &hint {
        Some(pin) => serde_json::from_slice::<VoiceCard>(&pin.bytes()?)
            .map_err(|e| format!("{}: {e}", pin.path.display()))?.variant_of,
        None => String::new(),
    };
    let marked = namespace::snapshot_names(dir, name, &parent_name)?;
    let mut guards = Vec::new();
    let mut child = None;
    let mut parent = None;
    for (key, _) in &marked {
        let bundle = Bundle::open(dir, key, &mut guards)?;
        if key == name {
            if bundle.card.variant_of != parent_name || hint.as_ref().map(|p| p.id) != bundle.sidecars.card.as_ref().map(|p| p.id) {
                return Err(CHANGED.into());
            }
            child = Some(bundle);
        } else {
            if !bundle.card.variant_of.is_empty() {
                return Err(CHANGED.into());
            }
            parent = Some(bundle);
        }
    }
    let child = child.ok_or(CHANGED)?;
    let (selected, current) = if source == "original" {
        (Bundle::open(&dir.join(".originals"), name, &mut guards)?, Some(child))
    } else {
        (child, None)
    };
    let snapshot = VoiceSnapshot { source, parent, selected, current, marked };
    if !same_snapshot_in(dir, &snapshot)? {
        return Err(CHANGED.into());
    }
    for (path, guard) in &guards {
        guard.verify(path)?;
    }
    Ok(snapshot)
}

pub(super) fn same_snapshot(p: &VoicePaths, expected: &VoiceSnapshot) -> Result<bool, String> {
    same_snapshot_in(&p.voices_dir, expected)
}

pub(super) fn same_snapshot_in(dir: &Path, expected: &VoiceSnapshot) -> Result<bool, String> {
    let check = || -> Result<bool, String> {
        check_folders(dir)?;
        let parent = expected.parent.as_ref().map_or("", |p| p.name.as_str());
        if namespace::snapshot_names(dir, &expected.name, parent)? != expected.marked {
            return Ok(false);
        }
        if let Some(parent) = &expected.parent {
            if !parent.matches(dir)? {
                return Ok(false);
            }
        }
        if let Some(current) = &expected.current {
            return Ok(current.matches(dir)? && expected.matches(&dir.join(".originals"))?);
        }
        expected.matches(dir)
    };
    match check() {
        Err(error) if error == CHANGED => Ok(false),
        result => result,
    }
}
