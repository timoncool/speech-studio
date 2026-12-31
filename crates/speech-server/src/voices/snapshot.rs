use super::{library::{self, VoiceCard, CHANGED}, namespace, ref_pick::Word, RenderInput, VoicePaths};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
};

pub(super) type Identity = (u64, u64, i128);

const BLOCK: usize = 64 * 1024;

fn read_recording(
    mut file: &File, path: &Path, length: u64, mut output: impl Write,
    mut check: impl FnMut() -> Result<(), String>,
) -> Result<String, String> {
    let failure = |e: io::Error| format!("{}: {e}", path.display());
    check()?;
    if file.metadata().map_err(failure)?.len() != length {
        return Err(CHANGED.into());
    }
    file.rewind().map_err(failure)?;
    let mut hash = blake3::Hasher::new();
    let mut buffer = [0; BLOCK];
    let mut remaining = length;
    while remaining != 0 {
        let count = remaining.min(BLOCK as u64) as usize;
        let block = &mut buffer[..count];
        if let Err(e) = file.read_exact(block) {
            return Err(if e.kind() == io::ErrorKind::UnexpectedEof { CHANGED.into() } else { failure(e) });
        }
        hash.update(block);
        output.write_all(block).map_err(failure)?;
        remaining -= count as u64;
        check()?;
    }
    if file.read(&mut buffer[..1]).map_err(failure)? != 0 || file.metadata().map_err(failure)?.len() != length {
        return Err(CHANGED.into());
    }
    check()?;
    Ok(hash.finalize().to_hex().to_string())
}

impl RenderInput {
    pub(crate) fn checked_audio(path: &Path, digest: &str) -> Result<Self, String> {
        use sha2::{Digest, Sha256};
        let input = Self::open_project_audio(path)?;
        if !path.symlink_metadata().map_err(|e| e.to_string())?.is_file() {
            return Err(format!("{}: {CHANGED}", path.display()));
        }
        let mut hash = Sha256::new();
        let mut file = input.file();
        let mut buffer = [0; 16384];
        loop {
            let count = file.read(&mut buffer).map_err(|e| format!("{}: {e}", path.display()))?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
        file.rewind().map_err(|e| e.to_string())?;
        let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if file.metadata().map_err(|e| e.to_string())?.len() == 0 || actual != digest {
            return Err(format!("{}: {CHANGED}", path.display()));
        }
        input.verify(path)?;
        Ok(input)
    }

    pub(crate) fn copy_audio(path: &Path, private: &Path) -> Result<(), String> {
        let original = Self::open_project_audio(path)?;
        let mut copy = File::create_new(private).map_err(|e| e.to_string())?;
        io::copy(&mut original.file(), &mut copy).map_err(|e| format!("{}: {e}", path.display()))?;
        original.verify(path)
    }
}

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

pub(super) struct Pin {
    pub(super) path: PathBuf,
    file: File,
    // Identity of the public entry, even when file is a private sidecar copy.
    pub(super) id: Identity,
}

impl Pin {
    pub(super) fn open(path: &Path) -> Result<Option<Self>, String> {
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

    pub(super) fn matches(&self) -> Result<bool, String> {
        if !Self::open(&self.path)?.is_some_and(|now| now.id == self.id) {
            return Ok(false);
        }
        #[cfg(unix)]
        if identity(&self.file).map_err(|e| e.to_string())? != self.id {
            return Ok(false);
        }
        Ok(true)
    }

    pub(super) fn guard(&self) -> Result<RenderInput, String> {
        let input = RenderInput::open(&self.path)?;
        if identity(input.file()).map_err(|e| e.to_string())? != self.id {
            return Err(CHANGED.into());
        }
        Ok(input)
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
        self.file.rewind().map_err(|e| e.to_string())?;
        if hash.finalize().to_hex().as_str() != library::recording_digest(&self.file, &self.path)? {
            return Err(CHANGED.into());
        }
        private.rewind().map_err(|e| e.to_string())?;
        self.file = private;
        Ok(())
    }

    pub(super) fn bytes(&self) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        (&self.file).read_to_end(&mut bytes).map_err(|e| format!("{}: {e}", self.path.display()))?;
        (&self.file).rewind().map_err(|e| e.to_string())?;
        if blake3::hash(&bytes).to_hex().as_str() != library::recording_digest(&self.file, &self.path)?
            || !self.matches()?
        {
            return Err(CHANGED.into());
        }
        Ok(bytes)
    }

    fn words(&self) -> Result<Vec<Word>, String> {
        serde_json::from_slice(&self.bytes()?).map_err(|e| format!("{}: {e}", self.path.display()))
    }
}

pub(super) fn words(dir: &Path, name: &str) -> Result<Option<Vec<Word>>, String> {
    namespace::access(dir, name)?;
    Pin::open(&dir.join(format!("{name}.words.json")))?.map(|pin| pin.words()).transpose()
}

pub(super) fn sidecar_bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
    Pin::open(path)?.map(|pin| pin.bytes()).transpose()
}

struct Sidecars {
    texts: Vec<Pin>,
    card: Option<Pin>,
    words: Option<Pin>,
}

impl Sidecars {
    fn pins(&self) -> impl Iterator<Item = &Pin> {
        self.texts.iter().chain(&self.card).chain(&self.words)
    }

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
        Ok((card, self.transcript()?))
    }

    fn transcript(&self) -> Result<Option<String>, String> {
        self.texts.first().map(|pin| {
            String::from_utf8(pin.bytes()?).map(|s| s.trim().to_owned())
                .map_err(|e| format!("{}: {e}", pin.path.display()))
        }).transpose()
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

pub(super) fn transcript(dir: &Path, name: &str) -> Result<Option<String>, String> {
    namespace::access(dir, name)?;
    let sidecars = Sidecars::open(dir, name)?;
    let text = sidecars.transcript()?;
    if !sidecars.matches(dir, name)? {
        return Err(CHANGED.into());
    }
    Ok(text.filter(|s| !s.is_empty()))
}

pub(super) fn summary(dir: &Path, name: &str, audio: &Path) -> Result<(u64, VoiceCard, Option<String>), String> {
    namespace::access(dir, name)?;
    let audio = Pin::open(audio)?.ok_or(CHANGED)?;
    let size = audio.file.metadata().map_err(|e| e.to_string())?.len();
    let sidecars = Sidecars::open(dir, name)?;
    let (card, text) = sidecars.read(name)?;
    if !audio.matches()? || !sidecars.matches(dir, name)?
        || library::audio_path(dir, name).as_ref() != Some(&audio.path)
    {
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
    audio_len: u64,
    sidecars: Sidecars,
}

impl Bundle {
    fn open(dir: &Path, name: &str, guards: &mut Vec<(PathBuf, RenderInput)>) -> Result<Self, String> {
        let path = library::audio_path(dir, name).ok_or(CHANGED)?;
        let audio = Pin::open(&path)?.ok_or(CHANGED)?;
        let audio_len = audio.file.metadata().map_err(|e| e.to_string())?.len();
        let sidecars = Sidecars::open(dir, name)?;
        for pin in std::iter::once(&audio).chain(sidecars.pins()) {
            guards.push((pin.path.clone(), pin.guard()?));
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
        let words = sidecars.words.as_ref().map(Pin::words).transpose()?;
        let audio_revision = read_recording(&audio.file, &path, audio_len, io::sink(), crate::jobs::check_cancelled)?;
        let revision = Self::live_revision(&audio, audio_len, &audio_revision, &sidecars)?;
        Ok(Self { name: name.into(), revision, audio_revision, card, transcript, words, audio, audio_len, sidecars })
    }

    fn live_revision(audio: &Pin, audio_len: u64, expected: &str, sidecars: &Sidecars) -> Result<String, String> {
        // Match transaction::revisions_of framing and order without reopening audio for an unbounded hash.
        let mut hash = blake3::Hasher::new();
        for pin in std::iter::once(audio).chain(&sidecars.texts).chain(&sidecars.words).chain(&sidecars.card) {
            let live = pin.guard()?;
            let is_audio = pin.path == audio.path;
            let len = if is_audio { audio_len } else { live.file().metadata().map_err(|e| e.to_string())?.len() };
            let digest = read_recording(live.file(), &pin.path, len, io::sink(), crate::jobs::check_cancelled)?;
            if is_audio && digest != expected {
                return Err(CHANGED.into());
            }
            live.verify(&pin.path)?;
            let name = pin.path.file_name().ok_or(CHANGED)?.as_encoded_bytes();
            hash.update(&(name.len() as u64).to_le_bytes());
            hash.update(name);
            hash.update(digest.as_bytes());
        }
        crate::jobs::check_cancelled()?;
        Ok(hash.finalize().to_hex().to_string())
    }

    fn matches_entries(&self, dir: &Path) -> Result<bool, String> {
        if self.audio.path.parent() != Some(dir) || !self.audio.matches()? {
            return Ok(false);
        }
        for ext in library::AUDIO_EXTS {
            let path = dir.join(format!("{}.{ext}", self.name));
            if path != self.audio.path && path.try_exists().map_err(|e| format!("{}: {e}", path.display()))? {
                return Ok(false);
            }
        }
        self.sidecars.matches(dir, &self.name)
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

fn remove_staged_audio(path: &Path, owner: &File) -> Result<(), String> {
    let Some(current) = Pin::open(path)? else { return Ok(()) };
    #[cfg(unix)]
    let owned = super::unix_identity(owner);
    #[cfg(windows)]
    let owned = identity(owner);
    if owned.map_err(|e| e.to_string())? == current.id {
        fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

impl VoiceSnapshot {
    pub(super) fn freeze_audio(&self) -> Result<FrozenAudio, String> {
        let work = tempfile::tempdir().map_err(|e| e.to_string())?;
        let (path, input) = self.copy_audio_into(work.path())?;
        Ok(FrozenAudio { path, input, _work: work })
    }

    pub(super) fn copy_audio_into(&self, dir: &Path) -> Result<(PathBuf, RenderInput), String> {
        self.stage_audio(dir, crate::jobs::check_cancelled)
    }

    fn stage_audio(
        &self, dir: &Path, mut check: impl FnMut() -> Result<(), String>,
    ) -> Result<(PathBuf, RenderInput), String> {
        check()?;
        let path = dir.join(self.audio.path.file_name().ok_or(CHANGED)?);
        let mut output = File::create_new(&path).map_err(|e| e.to_string())?;
        let result = (|| {
            let digest = read_recording(
                &self.audio.file, &self.audio.path, self.audio_len, &mut output, &mut check,
            )?;
            if digest != self.audio_revision {
                return Err(CHANGED.to_string());
            }
            // Keep the file ID pinned while releasing write access for RenderInput on Windows.
            let owner = Pin::open(&path)?.ok_or(CHANGED)?;
            if identity(&output).map_err(|e| e.to_string())? != owner.id {
                return Err(CHANGED.into());
            }
            output = owner.file;
            let input = RenderInput::open(&path)?;
            if identity(input.file()).map_err(|e| e.to_string())? != identity(&output).map_err(|e| e.to_string())?
                || read_recording(input.file(), &path, self.audio_len, io::sink(), &mut check)? != self.audio_revision
            {
                return Err(CHANGED.into());
            }
            input.verify(&path)?;
            check()?;
            Ok(input)
        })();
        let input = result.map_err(|error| match remove_staged_audio(&path, &output) {
            Ok(()) => error,
            Err(e) => format!("{error}; cleanup: {e}"),
        })?;
        Ok((path, input))
    }
}

pub(super) fn check_folders(dir: &Path, original: bool) -> Result<(), String> {
    let originals = original.then(|| dir.join(".originals"));
    for folder in std::iter::once(dir).chain(originals.as_deref()) {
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
    let original = source == "original";
    check_folders(dir, original)?;
    let hint = Pin::open(&dir.join(format!("{name}.json")))?;
    let parent_name = match &hint {
        Some(pin) => serde_json::from_slice::<VoiceCard>(&pin.bytes()?)
            .map_err(|e| format!("{}: {e}", pin.path.display()))?.variant_of,
        None => String::new(),
    };
    let marked = namespace::snapshot_names(dir, name, &parent_name, original)?;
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
    let (selected, current) = if original {
        let mut original = Bundle::open(&dir.join(".originals"), name, &mut guards)?;
        original.card = library::original_card(original.card, child.card.clone());
        (original, Some(child))
    } else {
        (child, None)
    };
    let snapshot = VoiceSnapshot { source, parent, selected, current, marked };
    if !verify_bundles(dir, &snapshot, guards)? {
        return Err(CHANGED.into());
    }
    crate::jobs::check_cancelled()?;
    Ok(snapshot)
}

pub(super) fn same_snapshot(p: &VoicePaths, expected: &VoiceSnapshot) -> Result<bool, String> {
    same_snapshot_in(&p.voices_dir, expected)
}

pub(super) fn same_snapshot_in(dir: &Path, expected: &VoiceSnapshot) -> Result<bool, String> {
    match verify_bundles(dir, expected, Vec::new()) {
        Err(error) if error == CHANGED => Ok(false),
        result => result,
    }
}

fn verify_bundles(
    dir: &Path, expected: &VoiceSnapshot, mut guards: Vec<(PathBuf, RenderInput)>,
) -> Result<bool, String> {
    let original = expected.source == "original";
    check_folders(dir, original)?;
    let parent = expected.parent.as_ref().map_or("", |p| p.name.as_str());
    let originals = dir.join(".originals");
    let current = expected.current.as_ref().unwrap_or(&expected.selected);
    let mut bundles = Vec::new();
    for (name, _) in &expected.marked {
        let bundle = if name == &current.name { current } else { expected.parent.as_ref().ok_or(CHANGED)? };
        bundles.push((dir, bundle));
    }
    if expected.current.is_some() {
        bundles.push((originals.as_path(), &expected.selected));
    }
    // All members must stay stable across the whole comparison, including
    // the interval spent hashing a different (possibly very long) recording.
    let already_guarded = !guards.is_empty();
    if !already_guarded && namespace::snapshot_names(dir, &expected.name, parent, original)? != expected.marked {
        return Ok(false);
    }
    for &(folder, bundle) in &bundles {
        if !bundle.matches_entries(folder)? {
            return Ok(false);
        }
        if !already_guarded {
            for pin in std::iter::once(&bundle.audio).chain(bundle.sidecars.pins()) {
                guards.push((pin.path.clone(), pin.guard()?));
            }
        }
    }
    for &(_, bundle) in &bundles {
        if Bundle::live_revision(&bundle.audio, bundle.audio_len, &bundle.audio_revision, &bundle.sidecars)? != bundle.revision {
            return Ok(false);
        }
    }
    if namespace::snapshot_names(dir, &expected.name, parent, original)? != expected.marked {
        return Ok(false);
    }
    for (folder, bundle) in bundles {
        if !bundle.matches_entries(folder)? {
            return Ok(false);
        }
    }
    for (path, guard) in guards {
        guard.verify(&path)?;
    }
    crate::jobs::check_cancelled()?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_stops_at_the_captured_length_and_rejects_early_eof() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("A.wav");
        let bytes = vec![7; BLOCK + 13];
        for length in [BLOCK, bytes.len() + 1] {
            fs::write(&path, &bytes).unwrap();
            let source = File::open(&path).unwrap();
            let writer = File::options().write(true).open(&path).unwrap();
            let mut output = Vec::new();
            let mut checks = 0;
            let result = read_recording(&source, &path, bytes.len() as u64, &mut output, || {
                checks += 1;
                if checks == 2 {
                    writer.set_len(length as u64).unwrap();
                }
                Ok(())
            });
            assert_eq!(result.unwrap_err(), CHANGED);
            assert_eq!(output, &bytes[..length.min(bytes.len())]);
        }
    }

    #[test]
    fn staging_checks_contents_and_never_overwrites_an_existing_copy() {
        let root = tempfile::tempdir().unwrap();
        let stage = tempfile::tempdir().unwrap();
        let source = root.path().join("A.wav");
        let path = stage.path().join("A.wav");
        let bytes = vec![3; BLOCK * 2 + 5];
        fs::write(&source, &bytes).unwrap();
        let snapshot = capture_in(root.path(), "A", "current").unwrap();
        assert_eq!(snapshot.audio_revision, blake3::hash(&bytes).to_hex().to_string());
        for length in [bytes.len() - 1, bytes.len(), bytes.len() + 1] {
            fs::write(&source, vec![4; length]).unwrap();
            assert_eq!(snapshot.copy_audio_into(stage.path()).err().unwrap(), CHANGED);
            assert!(!path.try_exists().unwrap());
        }
        fs::write(&source, &bytes).unwrap();
        let (copied, input) = snapshot.copy_audio_into(stage.path()).unwrap();
        assert_eq!(copied, path);
        input.verify(&path).unwrap();
        drop(input);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        fs::write(&path, b"previous").unwrap();
        assert!(snapshot.copy_audio_into(stage.path()).is_err());
        assert_eq!(fs::read(path).unwrap(), b"previous");
    }

    #[test]
    fn cancellation_after_one_block_only_removes_the_owned_copy() {
        let root = tempfile::tempdir().unwrap();
        let stage = tempfile::tempdir().unwrap();
        fs::write(root.path().join("A.wav"), vec![1; BLOCK * 3]).unwrap();
        let snapshot = capture_in(root.path(), "A", "current").unwrap();
        let path = stage.path().join("A.wav");
        for replace in [false, true] {
            let mut checks = 0;
            let result = snapshot.stage_audio(stage.path(), || {
                checks += 1;
                if checks == 3 {
                    assert_eq!(File::open(&path).unwrap().metadata().unwrap().len(), BLOCK as u64);
                    if replace {
                        fs::rename(&path, stage.path().join("moved.wav")).unwrap();
                        fs::write(&path, b"replacement").unwrap();
                    }
                    return Err(crate::jobs::CANCELLED.to_string());
                }
                Ok(())
            });
            assert_eq!(result.err().unwrap(), crate::jobs::CANCELLED);
            if replace {
                assert_eq!(fs::read(&path).unwrap(), b"replacement");
            } else {
                assert!(!path.try_exists().unwrap());
            }
        }
    }
}
