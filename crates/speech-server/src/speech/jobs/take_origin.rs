use std::fs::File;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, Weak};

use acpp_server::{Backend, Server, SERVERS};
use crate::engines::{acpp, audio8, models, qwen_tts, supertonic};
use crate::setup::FileSpec;
use crate::speech::project::{Restrictions, TakeOrigin, VoiceOrigin, WeightOrigin};
use crate::voices::{audio_revision, RenderInput, RenderVoice};

fn digest(value: &str) -> String {
    format!("blake3:{}", blake3::hash(value.as_bytes()).to_hex())
}

fn revision(value: &str) -> Option<String> {
    (value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())).then(|| value.to_ascii_lowercase())
}

// Match tts_host::native_text for both the style digest and per-phrase prefix.
pub(super) fn drama_style(raw: &str) -> String {
    raw.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'')
        .filter(|part| part.chars().any(char::is_alphanumeric))
        .collect::<Vec<_>>().join(" ")
}

// audio.cpp keys persistent derivatives by temporary input pathname. Once
// that input leaves the LRU and its last render ends, its keys are orphaned.
struct ReferenceDir {
    dir: tempfile::TempDir,
    derivatives: std::cell::RefCell<std::collections::BTreeMap<PathBuf, String>>,
}

impl ReferenceDir {
    fn new() -> Result<Rc<Self>, String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        Ok(Rc::new(Self { dir, derivatives: Default::default() }))
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }
}

impl Drop for ReferenceDir {
    fn drop(&mut self) {
        for (path, revision) in self.derivatives.get_mut() {
            if let Some(parent) = path.parent() {
                if let Err(e) = EngineReference::invalidate(parent, path, revision) {
                    tracing::warn!("Could not retire prepared reference: {e}");
                }
            }
        }
    }
}

// Model binding can be slow and may prune the host cache. Pin the already
// prepared project or library piece first, then copy it into the bound host.
#[derive(Clone)]
pub(super) struct ReferenceWitness {
    pub(super) path: PathBuf,
    pub(super) text: Option<String>,
    guard: Rc<RenderInput>,
    revision: String,
    // Drop the guard before removing a project snapshot on Windows.
    snapshot: Option<Rc<tempfile::TempDir>>,
}

impl ReferenceWitness {
    pub(super) fn pin(path: PathBuf, text: Option<String>, expected: Option<&str>) -> Result<Self, String> {
        let guard = RenderInput::open(&path)?;
        let revision = audio_revision(&path)?;
        if expected.is_some_and(|value| value != revision) {
            return Err(t!("speech-fragment-edited"));
        }
        guard.verify(&path)?;
        Ok(Self { path, text, guard: Rc::new(guard), revision, snapshot: None })
    }

    pub(super) fn bind(
        &self, repo: &Path, engine: &str, prepare: impl FnMut(&Path, &Path) -> Result<PathBuf, String>,
    ) -> Result<EngineReference, String> {
        self.guard.verify(&self.path)?;
        let reference = EngineReference::capture(repo, engine, &self.path, Some(&self.revision), prepare)?;
        self.guard.verify(&self.path)?;
        Ok(reference)
    }
}

// The host takes the input path but sends a different WAV to audio.cpp. Keep
// both cache entries pinned through all phrases, including a possible retry.
pub(super) struct EngineReference {
    pub(super) input: PathBuf,
    pub(super) sent: PathBuf,
    held: (Rc<RenderInput>, Option<RenderInput>),
    _private: Rc<ReferenceDir>,
    revisions: (String, String),
}

impl EngineReference {
    // Called under the capture lock, after releasing the Windows read guard.
    // Reject this attempt but let the next one rebuild from its private source.
    fn invalidate(cache: &Path, path: &Path, bad_revision: &str) -> Result<(), String> {
        if path.parent() != Some(cache) || !path.extension().is_some_and(|ext| ext == "wav") {
            return Err(t!("speech-fragment-edited"));
        }
        if path.try_exists().map_err(|e| e.to_string())? && audio_revision(path)? == bad_revision {
            std::fs::remove_file(path).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub(super) fn capture(
        repo: &Path, engine: &str, source: &Path, witnessed: Option<&str>,
        mut prepare: impl FnMut(&Path, &Path) -> Result<PathBuf, String>,
    ) -> Result<Self, String> {
        // A later check of the piece path cannot attest to the bytes copied
        // during conversion. Key and validate each engine input by the witness.
        let revision = audio_revision(source)?;
        if witnessed.is_some_and(|expected| expected != revision) {
            return Err(t!("speech-fragment-edited"));
        }
        if qwen_tts::is_engine(engine) {
            return Self::qwen(source, revision, crate::audio::media::extract_audio);
        }
        if !matches!(engine, acpp::HIGGS | audio8::ENGINE) {
            let dir = ReferenceDir::new()?;
            let (input, held) = super::snapshot_reference(source, dir.path(), &revision)?;
            let reference = Self {
                sent: input.clone(), input, held: (Rc::new(held), None), _private: dir,
                revisions: (revision.clone(), revision),
            };
            reference.verify()?;
            return Ok(reference);
        }
        let cache = acpp::reference_cache(repo);
        // Share the host's path/size/mtime key only while a render owns the
        // input. An idle worker must not keep a private recording alive.
        type Input = (PathBuf, String, std::rc::Weak<ReferenceDir>);
        thread_local! {
            static INPUTS: std::cell::RefCell<std::collections::VecDeque<Input>> =
                const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
        }
        let private = INPUTS.with_borrow_mut(|inputs| -> Result<_, String> {
            inputs.retain(|(_, _, dir)| dir.strong_count() != 0);
            if let Some(dir) = inputs.iter().find(|(root, raw, _)| root == &cache && raw == &revision)
                .and_then(|(_, _, dir)| dir.upgrade())
            {
                return Ok(dir);
            }
            let dir = ReferenceDir::new()?;
            inputs.push_front((cache.clone(), revision.clone(), Rc::downgrade(&dir)));
            Ok(dir)
        })?;
        let input = private.path().join(format!("input-{revision}.wav"));
        static VALIDATED: Mutex<std::collections::VecDeque<(PathBuf, String)>> =
            Mutex::new(std::collections::VecDeque::new());
        let mut validated = VALIDATED.lock().map_err(|e| e.to_string())?;
        let mut created = false;
        if !input.try_exists().map_err(|e| e.to_string())? {
            std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
            let mut staged = tempfile::NamedTempFile::new_in(private.path()).map_err(|e| e.to_string())?;
            let mut src = File::open(source).map_err(|e| e.to_string())?;
            std::io::copy(&mut src, staged.as_file_mut()).map_err(|e| e.to_string())?;
            if audio_revision(staged.path())? != revision {
                return Err(t!("speech-fragment-edited"));
            }
            match staged.persist_noclobber(&input) {
                Ok(_) => created = true,
                Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        let result = Self::prepare_acpp(&cache, private.clone(), input.clone(), revision.clone(), &mut validated, &mut prepare);
        if created && result.is_err() {
            Self::invalidate(private.path(), &input, &revision)?;
        }
        result
    }

    fn prepare_acpp(
        cache: &Path, private: Rc<ReferenceDir>, input: PathBuf, revision: String,
        validated: &mut std::collections::VecDeque<(PathBuf, String)>,
        prepare: &mut impl FnMut(&Path, &Path) -> Result<PathBuf, String>,
    ) -> Result<Self, String> {
        let original = RenderInput::open(&input)?;
        let stored = audio_revision(&input)?;
        if stored != revision {
            drop(original);
            Self::invalidate(private.path(), &input, &stored)?;
            return Err(t!("speech-fragment-edited"));
        }
        let sent = prepare(cache, &input)?;
        let prepared = RenderInput::open(&sent)?;
        let actual = audio_revision(&sent)?;
        if sent.parent() == Some(cache) {
            private.derivatives.borrow_mut().insert(sent.clone(), actual.clone());
        }
        // The shared cache key contains no output checksum. Establish the
        // expected bytes in an empty cache once per immutable input.
        let expected = match validated.iter().position(|(path, _)| path == &input) {
            Some(i) => validated.remove(i).expect("validated reference").1,
            None => {
                let private = tempfile::tempdir().map_err(|e| e.to_string())?;
                audio_revision(&prepare(private.path(), &input)?)?
            }
        };
        if expected != actual {
            drop(prepared);
            Self::invalidate(cache, &sent, &actual)?;
            return Err(t!("speech-fragment-edited"));
        }
        original.verify(&input)?;
        prepared.verify(&sent)?;
        validated.push_front((input.clone(), expected));
        validated.truncate(64);
        Ok(Self {
            input, sent, held: (Rc::new(original), Some(prepared)), _private: private,
            revisions: (revision, actual),
        })
    }

    // Mirror tts_host::qwen_reference followed by Qwen's server_request. The
    // encoded WAV is evidence, not another input to be converted a second time.
    fn qwen(source: &Path, raw: String, mut extract: impl FnMut(&Path, &Path, u32, u32) -> Result<(), String>) -> Result<Self, String> {
        use crate::audio::wavio;
        type Pair = (String, String, std::rc::Weak<RenderInput>, std::rc::Weak<ReferenceDir>);
        thread_local! {
            static REFERENCES: std::cell::RefCell<std::collections::VecDeque<Pair>> =
                const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
        }
        let cached = REFERENCES.with_borrow_mut(|pairs| {
            pairs.retain(|(_, _, guard, dir)| guard.strong_count() != 0 && dir.strong_count() != 0);
            let i = pairs.iter().position(|(revision, ..)| revision == &raw)?;
            let (_, revision, guard, dir) = pairs.remove(i)?;
            Some((revision, guard.upgrade()?, dir.upgrade()?))
        });
        // The host may retain decoded samples even if synthesis failed before
        // our final verification. Never reuse a path whose guard fired.
        let cached = cached.filter(|(_, guard, dir)| {
            if let Err(error) = guard.verify(&dir.path().join("source.wav")) {
                tracing::warn!("Discarding changed Qwen reference: {error}");
                return false;
            }
            true
        });
        let (sent_revision, guard, dir) = match cached {
            Some(pair) => pair,
            None => {
                let dir = ReferenceDir::new()?;
                let input = dir.path().join("source.wav");
                std::fs::copy(source, &input).map_err(|e| e.to_string())?;
                let guard = RenderInput::open(&input)?;
                if audio_revision(&input)? != raw {
                    return Err(t!("speech-fragment-edited"));
                }
                // The host decodes source.wav itself. A single unguarded
                // conversion output cannot witness the bytes it will encode.
                let mut convert = || -> Result<Vec<u8>, String> {
                    let output = tempfile::tempdir().map_err(|e| e.to_string())?;
                    let mono = output.path().join("mono.wav");
                    extract(&input, &mono, qwen_tts::SAMPLE_RATE, 1)?;
                    let converted = RenderInput::open(&mono)?;
                    let (samples, rate) = wavio::read_mono_f32(&mono)?;
                    converted.verify(&mono)?;
                    guard.verify(&input)?;
                    if rate != qwen_tts::SAMPLE_RATE || samples.is_empty() || !samples.iter().all(|s| s.is_finite()) {
                        return Err(t!("speech-fragment-edited"));
                    }
                    Ok(wavio::encode_wav(&samples, rate as i32, 1))
                };
                let encoded = convert()?;
                if convert()? != encoded {
                    return Err(t!("speech-fragment-edited"));
                }
                std::fs::write(dir.path().join("sent.wav"), &encoded).map_err(|e| e.to_string())?;
                (blake3::hash(&encoded).to_hex().to_string(), Rc::new(guard), dir)
            }
        };
        let input = dir.path().join("source.wav");
        let sent = dir.path().join("sent.wav");
        let encoded = RenderInput::open(&sent)?;
        let pair = Self {
            input, sent, held: (guard, Some(encoded)), _private: dir,
            revisions: (raw.clone(), sent_revision.clone()),
        };
        pair.verify()?;
        REFERENCES.with_borrow_mut(|pairs| {
            pairs.push_front((raw, sent_revision, Rc::downgrade(&pair.held.0), Rc::downgrade(&pair._private)));
        });
        Ok(pair)
    }

    // The host attests to the decoder input, even on a cache hit. The
    // recording revision we publish describes the corresponding encoded WAV.
    pub(super) fn witnessed_audio(&self, source: Option<&str>) -> Option<blake3::Hash> {
        let (input, sent) = &self.revisions;
        if source != Some(input.as_str()) {
            return None;
        }
        Some(blake3::Hash::from_hex(sent).expect("encoded reference revision"))
    }

    pub(super) fn verify(&self) -> Result<(), String> {
        let (input, sent) = &self.revisions;
        if audio_revision(&self.input)? != *input || (self.input != self.sent && audio_revision(&self.sent)? != *sent) {
            return Err(t!("speech-fragment-edited"));
        }
        self.held.0.verify(&self.input)?;
        if let Some(guard) = &self.held.1 {
            guard.verify(&self.sent)?;
        }
        Ok(())
    }
}

pub(super) fn local_voice(
    preset: Option<&str>, reference: Option<&Path>, library: Option<&RenderVoice>, continued: bool,
) -> Result<VoiceOrigin, String> {
    if let Some(id) = preset {
        return Ok(VoiceOrigin::Preset { id: digest(id) });
    }
    let Some(path) = reference else { return Ok(VoiceOrigin::NoReference) };
    let used = audio_revision(path)?;
    if let Some(source) = library {
        let restrictions = source.terms().map_or(Restrictions::Unknown, |(license, declared)| {
            match license.to_ascii_uppercase().as_str() {
                "CC-BY-4.0" | "CC-BY-3.0" if declared => Restrictions::DeclaredAttribution,
                "CC-BY-4.0" | "CC-BY-3.0" => Restrictions::Attribution,
                id if id.starts_with("CC-BY-NC-") && declared => Restrictions::DeclaredNonCommercial,
                id if id.starts_with("CC-BY-NC-") => Restrictions::NonCommercial,
                _ if declared => Restrictions::DeclaredOtherTerms,
                _ => Restrictions::OtherTerms,
            }
        });
        Ok(VoiceOrigin::Library {
            audio_revision: source.recording_revision().to_owned(),
            reference_revision: used,
            source_revision: source.confirmed_revision().and_then(revision),
            restrictions,
        })
    } else if continued {
        Ok(VoiceOrigin::Continuation { audio_revision: used })
    } else {
        Ok(VoiceOrigin::OwnRef { audio_revision: used })
    }
}

// The host can reuse a resident loaded before a model file was replaced. Manifest
// revisions identify the configured release, never the bytes in that resident.
fn manifest_files(root: &Path, engine: &str, tag: &str, preset: bool) -> Vec<(PathBuf, &'static FileSpec)> {
    let mut paths = Vec::new();
    match engine {
        "higgs" => {
            let Some(quant) = tag.strip_prefix("higgs:") else { return Vec::new() };
            let path = acpp::higgs_gguf(root);
            if path != root.join(format!("higgs-{quant}/{quant}.gguf")) {
                return Vec::new();
            }
            paths.push(path);
        }
        audio8::ENGINE => paths.push(audio8::gguf(root)),
        qwen_tts::ENGINE | qwen_tts::ENGINE_STRESS => {
            let Some((_, quant)) = tag.split_once(':') else { return Vec::new() };
            let Some(talker) = qwen_tts::talker(root, quant, !preset) else { return Vec::new() };
            paths.push(talker);
            paths.push(qwen_tts::dir(root).join(qwen_tts::CODEC));
            if engine == qwen_tts::ENGINE_STRESS {
                paths.push(qwen_tts::dir(root).join(qwen_tts::STRESS_LORA));
            }
        }
        models::DRAMA_TTS | supertonic::ENGINE => {}
        _ => return Vec::new(),
    }
    let mut files = Vec::new();
    for component in crate::setup::manifest() {
        for file in component.files {
            let Ok(relative) = Path::new(file.dest_rel).strip_prefix("models") else { continue };
            let selected = match engine {
                models::DRAMA_TTS => component.id == models::DRAMA_TTS && file.dest_rel.ends_with(".safetensors"),
                supertonic::ENGINE => component.id == supertonic::DIR && file.dest_rel.ends_with(".onnx"),
                _ => paths.contains(&root.join(relative)),
            };
            if selected {
                files.push((root.join(relative), file));
            }
        }
    }
    if !paths.iter().all(|p| files.iter().any(|(path, _)| path == p)) {
        return Vec::new();
    }
    files
}

#[derive(Clone, PartialEq)]
struct FileIdentity {
    volume: u64,
    index: u64,
    change: i128,
}

#[cfg(windows)]
fn identity(file: &File) -> std::io::Result<FileIdentity> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, GetFileInformationByHandleEx, FileBasicInfo,
        BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO,
    };
    let mut id = BY_HANDLE_FILE_INFORMATION::default();
    let mut basic = FILE_BASIC_INFO::default();
    // LastWriteTime can be restored after overwriting the file; ChangeTime also
    // tracks that metadata change. Both queries use the same read-share handle.
    let handle = file.as_raw_handle();
    if unsafe { GetFileInformationByHandle(handle, &mut id) } == 0
        || unsafe { GetFileInformationByHandleEx(handle, FileBasicInfo, (&mut basic as *mut FILE_BASIC_INFO).cast(),
            std::mem::size_of_val(&basic) as u32) } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(FileIdentity {
        volume: id.dwVolumeSerialNumber.into(),
        index: (u64::from(id.nFileIndexHigh) << 32) | u64::from(id.nFileIndexLow),
        change: basic.ChangeTime.into(),
    })
}

#[cfg(unix)]
fn identity(file: &File) -> std::io::Result<FileIdentity> {
    let (volume, index, change) = crate::voices::unix_identity(file)?;
    Ok(FileIdentity { volume, index, change })
}

#[derive(Clone, PartialEq)]
struct Pin {
    path: PathBuf,
    id: FileIdentity,
    #[cfg(windows)]
    route: Vec<FileIdentity>,
    sha256: &'static str,
}

struct WeightFiles {
    pins: Vec<Pin>,
    handles: Vec<Arc<RenderInput>>,
    invalid: Arc<std::sync::atomic::AtomicBool>,
}

impl WeightFiles {
    fn open(files: &[(PathBuf, &FileSpec)]) -> std::io::Result<Option<Self>> {
        let mut pins = Vec::new();
        let mut handles = Vec::new();
        for (path, spec) in files {
            let guard = match RenderInput::open(path) {
                Ok(guard) => guard,
                Err(error) => {
                    tracing::debug!("weight evidence unavailable: {error}");
                    return Ok(None);
                }
            };
            let file = guard.file();
            let id = identity(file)?;
            if id.change == 0 || id.index == 0 || file.metadata()?.len() != spec.size {
                return Ok(None);
            }
            #[cfg(windows)]
            let route = guard.route_handles().iter().map(identity).collect::<std::io::Result<Vec<_>>>()?;
            #[cfg(windows)]
            if route.iter().any(|node| node.index == 0 || node.change == 0) {
                return Ok(None);
            }
            pins.push(Pin {
                path: path.clone(), id, sha256: spec.sha256,
                #[cfg(windows)]
                route,
            });
            handles.push(Arc::new(guard));
        }
        Ok((!pins.is_empty()).then_some(Self { pins, handles, invalid: Arc::new(false.into()) }))
    }

    fn unchanged(&self) -> std::io::Result<bool> {
        if self.invalid.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(false);
        }
        let result = self.check_routes();
        if !matches!(result, Ok(true)) {
            self.invalidate();
        }
        result
    }

    fn invalidate(&self) {
        self.invalid.store(true, std::sync::atomic::Ordering::Release);
    }

    fn check_routes(&self) -> std::io::Result<bool> {
        for (pin, guard) in self.pins.iter().zip(&self.handles) {
            if guard.verify(&pin.path).is_err() {
                return Ok(false);
            }
            let current = match File::open(&pin.path) {
                Ok(current) => current,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(e),
            };
            if identity(guard.file())? != pin.id || identity(&current)? != pin.id {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn verify(&mut self) -> Result<bool, String> {
        use sha2::{Digest, Sha256};
        use std::io::Read;
        let mut buf = vec![0; 1024 * 1024];
        for (pin, guard) in self.pins.iter().zip(&self.handles) {
            let mut file = guard.file();
            let mut hash = Sha256::new();
            loop {
                crate::jobs::check_cancelled()?;
                let read = file.read(&mut buf).map_err(|e| e.to_string())?;
                if read == 0 {
                    break;
                }
                hash.update(&buf[..read]);
            }
            let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
            if digest != pin.sha256 {
                return Ok(false);
            }
        }
        self.unchanged().map_err(|e| e.to_string())
    }

    fn evidence<S>(&self, bound: Option<&Arc<S>>, current: Option<&Arc<S>>) -> Result<WeightOrigin, String> {
        if let (Some(bound), Some(current)) = (bound, current) {
            if Arc::ptr_eq(bound, current) && self.unchanged().map_err(|e| e.to_string())? {
                return Ok(WeightOrigin::Verified { sha256: self.pins.iter().map(|p| p.sha256.to_owned()).collect() });
            }
        }
        Ok(WeightOrigin::Unknown)
    }
}

struct ResidentProof<S> {
    server: Weak<S>,
    pins: Vec<Pin>,
    invalid: Arc<std::sync::atomic::AtomicBool>,
    // Unix watches survive an idle interval without denying removal. Windows
    // pins include every directory's file ID and ChangeTime instead: the
    // share-denying handles must live only as long as an active binding.
    #[cfg(unix)]
    watches: Vec<Arc<RenderInput>>,
    #[cfg(windows)]
    active: Vec<Weak<RenderInput>>,
}

impl<S> ResidentProof<S> {
    fn new(server: &Arc<S>, files: &WeightFiles) -> Self {
        Self {
            server: Arc::downgrade(server), pins: files.pins.clone(), invalid: files.invalid.clone(),
            #[cfg(unix)]
            watches: files.handles.clone(),
            #[cfg(windows)]
            active: files.handles.iter().map(Arc::downgrade).collect(),
        }
    }

    fn live(&self) -> bool {
        self.server.strong_count() != 0 && !self.invalid.load(std::sync::atomic::Ordering::Acquire)
    }

    fn reuse(&self, server: &Arc<S>, files: &mut WeightFiles) -> Result<bool, String> {
        if !self.live() || !self.server.ptr_eq(&Arc::downgrade(server))
            || self.pins.iter().map(|p| &p.path).ne(files.pins.iter().map(|p| &p.path)) {
            return Ok(false);
        }
        #[cfg(unix)]
        let unchanged = self.pins == files.pins;
        #[cfg(windows)]
        let unchanged = self.pins.iter().zip(&files.pins).zip(&self.active).all(|((original, current), active)| {
            // During overlapping binds the directory locks never lapsed.
            // Creating a sibling in e.g. TEMP can also advance ChangeTime.
            original == current || (active.upgrade().is_some()
                && original.id == current.id && original.sha256 == current.sha256
                && original.route.iter().map(|d| (d.volume, d.index))
                    .eq(current.route.iter().map(|d| (d.volume, d.index))))
        });
        if !unchanged {
            self.invalid.store(true, std::sync::atomic::Ordering::Release);
            return Ok(false);
        }
        files.invalid = self.invalid.clone();
        #[cfg(unix)]
        files.handles.clone_from(&self.watches);
        files.unchanged().map_err(|e| e.to_string())
    }
}

static RESIDENTS: Mutex<Vec<ResidentProof<Server>>> = Mutex::new(Vec::new());

fn remember_resident(server: &Arc<Server>, files: &Arc<WeightFiles>) -> Result<(), String> {
    let mut proofs = RESIDENTS.lock().map_err(|e| e.to_string())?;
    #[cfg(unix)]
    if proofs.is_empty() {
        std::thread::Builder::new().name("speech-weight-guards".into()).spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_millis(250));
            let mut proofs = RESIDENTS.lock().unwrap_or_else(|e| e.into_inner());
            proofs.retain(ResidentProof::live);
            if proofs.is_empty() {
                break;
            }
        }).map_err(|e| e.to_string())?;
    }
    proofs.retain(ResidentProof::live);
    proofs.push(ResidentProof::new(server, files));
    Ok(())
}

pub(super) struct Binding {
    root: PathBuf,
    backend: Backend,
    tag: String,
    entry: PathBuf,
    files: Arc<WeightFiles>,
    previous: Option<Arc<Server>>,
    renderer: Option<Arc<Server>>,
}

impl Binding {
    pub(super) fn warming(p: &super::SpeechPaths, engine: &str, clones: bool) -> Result<Option<Self>, String> {
        let tag = match engine {
            "higgs" => format!("higgs:{}", super::higgs_quant(p)),
            qwen_tts::ENGINE | qwen_tts::ENGINE_STRESS => format!("{engine}:{}", models::qwen_quant(&p.models_root)),
            _ => return Ok(None),
        };
        let preset = engine == qwen_tts::ENGINE && !clones;
        let specs = manifest_files(&p.models_root, engine, &tag, preset);
        Self::capture(&p.models_root, engine, &tag, preset, &specs)
    }

    fn capture(root: &Path, engine: &str, tag: &str, preset: bool, specs: &[(PathBuf, &FileSpec)]) -> Result<Option<Self>, String> {
        if cfg!(all(unix, not(any(target_os = "linux", target_vendor = "apple", target_os = "freebsd")))) {
            return Ok(None);
        }
        // Only these server renderers support Tts::checked_tag, which checks
        // the actual resident's build, backend and model against the selection.
        if !(engine == acpp::HIGGS || (qwen_tts::is_engine(engine) && !preset)) {
            return Ok(None);
        }
        let Some(mut files) = WeightFiles::open(specs).map_err(|e| e.to_string())? else { return Ok(None) };
        let entry = match engine {
            qwen_tts::ENGINE | qwen_tts::ENGINE_STRESS => {
                let Some(talker) = files.pins.iter().find(|p| p.path.extension().is_some_and(|e| e == "gguf")
                    && p.path != qwen_tts::dir(root).join(qwen_tts::CODEC)) else { return Ok(None) };
                talker.path.clone()
            }
            _ => files.pins[0].path.clone(),
        };
        let backend = acpp::build_for(models::server_choice(root, "tts_backend"))?.backend();
        let server = {
            let Some(_gate) = acpp::try_one_at_a_time(acpp::backend_key(backend)) else { return Ok(None) };
            SERVERS.running(backend)
        };
        if let Some(live) = &server {
            let proofs = RESIDENTS.lock().map_err(|e| e.to_string())?;
            let mut verified = false;
            for proof in proofs.iter() {
                if proof.reuse(live, &mut files)? {
                    verified = true;
                    break;
                }
            }
            if !verified {
                return Ok(None);
            }
        } else if !files.verify()? {
            return Ok(None);
        }
        let files = Arc::new(files);
        Ok(Some(Self { root: root.into(), backend, tag: tag.to_owned(), entry, files, previous: server, renderer: None }))
    }

    // A model tag doesn't expose the device. Never choose between two
    // compatible processes using the backend sampled before binding.
    fn live_renderer(&self) -> Option<Arc<Server>> {
        // checked_tag validates the bound model against the current selection;
        // that selection must also still match the one we pinned before load.
        if !acpp::build_for(models::server_choice(&self.root, "tts_backend"))
            .is_ok_and(|build| build.backend() == self.backend)
        {
            return None;
        }
        let (engine, _) = self.tag.split_once(':')?;
        unique_renderer(self.backend, |backend| {
            SERVERS.running(backend).filter(|live| {
                live.config().models.iter().any(|m| m.id == engine && m.path == self.entry)
            })
        })
    }

    pub(super) fn bound(&mut self, checked_tag: &str) -> Result<(), String> {
        let Some(live) = self.live_renderer() else {
            self.files.invalidate();
            return Ok(());
        };
        if checked_tag != self.tag || self.previous.as_ref().is_some_and(|old| !Arc::ptr_eq(old, &live))
            || !self.files.unchanged().map_err(|e| e.to_string())?
        {
            self.files.invalidate();
            return Ok(());
        }
        if self.previous.is_none() {
            remember_resident(&live, &self.files)?;
        }
        self.renderer = Some(live);
        Ok(())
    }

    fn finish(self) -> Result<WeightOrigin, String> {
        let evidence = self.files.evidence(self.renderer.as_ref(), self.live_renderer().as_ref())?;
        if evidence == WeightOrigin::Unknown {
            self.files.invalidate();
        }
        Ok(evidence)
    }
}

fn unique_renderer<S>(expected: Backend, running: impl Fn(Backend) -> Option<Arc<S>>) -> Option<Arc<S>> {
    let mut candidates = [Backend::Cuda, Backend::Vulkan, Backend::Cpu, Backend::Metal]
        .into_iter().filter_map(|backend| running(backend).map(|s| (backend, s)));
    let (backend, renderer) = candidates.next()?;
    (backend == expected && candidates.next().is_none()).then_some(renderer)
}

fn google_path(model: &str, voice: &str, text: &str, style: &str, n: u32) -> PathBuf {
    let key = blake3::hash(format!("{model}|{voice}|{text}|{style}|{n}").as_bytes()).to_hex();
    Path::new("cloud").join("google").join(format!("{}.wav", &key[..20]))
}

fn google_order(model: &str, voice: &str, text: &str, style: &str, n: u32) -> blake3::Hash {
    blake3::hash(&serde_json::to_vec(&(model, voice, text, style, n)).expect("Google request fields"))
}

// Only keep's finalized mono float WAV is recoverable. A transient failure
// to read a purchase must not be mistaken for a corrupt recording.
fn completed_google_wav(path: &Path) -> Result<bool, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let validate = || -> Result<bool, hound::Error> {
        let mut reader = hound::WavReader::new(bytes.as_slice())?;
        let spec = reader.spec();
        if spec.channels != 1 || spec.sample_rate != super::SR || spec.bits_per_sample != 32
            || spec.sample_format != hound::SampleFormat::Float || reader.len() == 0
        {
            return Ok(false);
        }
        for sample in reader.samples::<f32>() {
            if !sample?.is_finite() {
                return Ok(false);
            }
        }
        Ok(true)
    };
    match validate() {
        Ok(true) => Ok(true),
        invalid => {
            let quarantine = path.with_extension("incomplete");
            std::fs::rename(path, &quarantine).map_err(|e| format!("{}: {e}", path.display()))?;
            tracing::warn!("Incomplete Google WAV quarantined at {}: {invalid:?}", quarantine.display());
            Ok(false)
        }
    }
}

// Remove only an empty parent. A concurrent writer, a quarantined artifact
// or an unpublished purchase keeps its own subdirectory.
struct GooglePending<'a>(&'a Path);

impl Drop for GooglePending<'_> {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir(self.0) {
            if !matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty) {
                tracing::warn!("Cannot retire Google recovery directory: {e}");
            }
        }
    }
}

// A direct call has to start in an empty cache to distinguish an unpriced
// response from a hit. Its WAV is already paid for before publication. Find
// interrupted calls by structured order, never by the ambiguous cache key.
fn recover_google(project: &Path, relative: &Path, order: blake3::Hash) -> Result<PathBuf, String> {
    let pending = project.join("cloud").join(format!(".direct-{}", order.to_hex()));
    let cached = project.join(relative);
    match std::fs::symlink_metadata(&cached) {
        Ok(meta) if meta.is_file() => return Ok(pending),
        Ok(_) => return Err(format!("{}: not a file", cached.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    let entries = match std::fs::read_dir(&pending) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(pending),
        Err(e) => return Err(e.to_string()),
    };
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            continue;
        }
        let dir = entry.path();
        let wav = dir.join(relative);
        if !wav.try_exists().map_err(|e| e.to_string())? {
            continue;
        }
        let root = project.canonicalize().map_err(|e| e.to_string())?;
        let expected = root.join(wav.strip_prefix(project).map_err(|e| e.to_string())?);
        if wav.canonicalize().map_err(|e| e.to_string())? != expected
            || !wav.symlink_metadata().map_err(|e| e.to_string())?.is_file()
        {
            return Err(t!("speech-fragment-edited"));
        }
        // A concurrent writer may not have finalized the WAV header yet.
        let writing = dir.join(".writing");
        let lock = match File::options().read(true).write(true).open(&writing) {
            Ok(file) => {
                file.try_lock().map_err(|e| e.to_string())?;
                Some(file)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        if !completed_google_wav(&wav)? {
            continue;
        }
        std::fs::create_dir_all(cached.parent().expect("Google cache")).map_err(|e| e.to_string())?;
        std::fs::rename(&wav, &cached).map_err(|e| e.to_string())?;
        if let Some(file) = lock {
            drop(file);
            std::fs::remove_file(writing).map_err(|e| e.to_string())?;
        }
        let cloud = dir.join("cloud");
        let failed = cloud.join("google-failed.json");
        if failed.try_exists().map_err(|e| e.to_string())? {
            std::fs::remove_file(failed).map_err(|e| e.to_string())?;
        }
        for path in [cloud.join("google"), cloud, dir] {
            std::fs::remove_dir(path).map_err(|e| e.to_string())?;
        }
        break;
    }
    drop(GooglePending(&pending));
    Ok(pending)
}

fn sample_digest(samples: &[f32]) -> blake3::Hash {
    let mut hash = blake3::Hasher::new();
    for sample in samples {
        hash.update(&sample.to_le_bytes());
    }
    hash.finalize()
}

type GoogleEvidence = std::collections::HashMap<(PathBuf, blake3::Hash), blake3::Hash>;
pub(super) type GoogleWriter<'a> = dyn Fn(&crate::app::google::Want, &[f32]) + Sync + 'a;

// The synchronous scope owns this map until its last block. A later job (even
// on the same worker) cannot authenticate an old cache entry by its filename.
thread_local! {
    static PREFETCHED: std::cell::RefCell<Weak<GoogleEvidence>> = const { std::cell::RefCell::new(Weak::new()) };
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum ProjectPreparation {
    Whole,
    Limited(u64),
    Continuation(u32),
}

struct ProjectPiece {
    source: PathBuf,
    revision: String,
    preparation: ProjectPreparation,
    trimmed: bool,
    witness: ReferenceWitness,
}

#[derive(Default)]
struct Leases {
    engines: std::cell::RefCell<std::collections::VecDeque<(Option<RenderVoice>, EngineReference)>>,
    projects: std::cell::RefCell<std::collections::VecDeque<ProjectPiece>>,
}

thread_local! {
    static REFERENCE_JOBS: std::cell::RefCell<Vec<std::rc::Weak<Leases>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

// The synchronous scope spans all blocks, takes and QC retries. Keep only
// weak links on the worker, including when a nested job fails or unwinds.
pub(super) struct ReferenceJob(Rc<Leases>);

impl Default for ReferenceJob {
    fn default() -> Self {
        let job = Self(Rc::default());
        REFERENCE_JOBS.with_borrow_mut(|jobs| jobs.push(Rc::downgrade(&job.0)));
        job
    }
}

impl Drop for ReferenceJob {
    fn drop(&mut self) {
        REFERENCE_JOBS.with_borrow_mut(|jobs| jobs.retain(|job| !job.ptr_eq(&Rc::downgrade(&self.0))));
    }
}

impl ReferenceJob {
    fn current() -> Option<Rc<Leases>> {
        REFERENCE_JOBS.with_borrow(|jobs| jobs.last().and_then(std::rc::Weak::upgrade))
    }

    pub(super) fn project(
        source: &Path, preparation: ProjectPreparation, text: &str,
        mut prepare: impl FnMut(&Path) -> Result<PathBuf, String>,
    ) -> Result<ReferenceWitness, String> {
        let original = RenderInput::open(source)?;
        let revision = audio_revision(source)?;
        let job = Self::current();
        let cached = job.as_ref().and_then(|job| {
            let mut projects = job.projects.borrow_mut();
            let index = projects.iter().position(|piece| piece.source == source
                && piece.revision == revision && piece.preparation == preparation)?;
            projects.remove(index)
        });
        let piece = match cached {
            Some(piece) => {
                let witness = &piece.witness;
                witness.guard.verify(&witness.path)?;
                if audio_revision(&witness.path)? != witness.revision {
                    return Err(t!("speech-fragment-edited"));
                }
                piece
            }
            None => {
                let snapshot = Rc::new(tempfile::tempdir().map_err(|e| e.to_string())?);
                let (input, guard) = super::snapshot_reference(source, snapshot.path(), &revision)?;
                let prepared = prepare(&input)?;
                let trimmed = matches!(preparation, ProjectPreparation::Limited(_)) && prepared != input;
                let mut witness = if prepared == input {
                    if matches!(preparation, ProjectPreparation::Continuation(_)) {
                        return Err(t!("speech-fragment-edited"));
                    }
                    ReferenceWitness::pin(prepared, None, Some(&revision))?
                } else {
                    // A converter publishes by pathname, not by digest. Compare
                    // independent outputs before admitting either to the job.
                    if preparation == ProjectPreparation::Whole || prepared.parent() != Some(snapshot.path()) {
                        return Err(t!("speech-fragment-edited"));
                    }
                    let proof = tempfile::tempdir().map_err(|e| e.to_string())?;
                    let (copy, input_guard) = super::snapshot_reference(source, proof.path(), &revision)?;
                    let output = prepare(&copy)?;
                    if output == copy || output.parent() != Some(proof.path()) {
                        return Err(t!("speech-fragment-edited"));
                    }
                    let expected = ReferenceWitness::pin(output, None, None)?;
                    let piece = ReferenceWitness::pin(prepared, None, Some(&expected.revision))?;
                    expected.guard.verify(&expected.path)?;
                    input_guard.verify(&copy)?;
                    piece
                };
                guard.verify(&input)?;
                witness.snapshot = Some(snapshot);
                ProjectPiece { source: source.to_owned(), revision, preparation, trimmed, witness }
            }
        };
        original.verify(source)?;
        let mut reference = piece.witness.clone();
        // A transcript can change independently of the recording. A trimmed
        // piece no longer says the full transcript, even on a cache hit.
        if !piece.trimmed && !text.trim().is_empty() {
            reference.text = Some(text.trim().to_owned());
        }
        if let Some(job) = job {
            let mut projects = job.projects.borrow_mut();
            projects.push_front(piece);
            projects.truncate(4);
        }
        Ok(reference)
    }

    pub(super) fn keep(library: Option<RenderVoice>, reference: EngineReference) {
        let Some(job) = Self::current() else { return };
        let mut leases = job.engines.borrow_mut();
        leases.retain(|(voice, previous)| previous.input != reference.input
            || voice.as_ref().map(RenderVoice::audio) != library.as_ref().map(RenderVoice::audio));
        leases.push_front((library, reference));
        leases.truncate(4);
    }
}

// synth_scope owns this even for an all-local selection (the default case).
#[derive(Default)]
pub(super) struct SynthesisSession {
    _references: ReferenceJob,
    ids: std::collections::HashSet<String>,
    evidence: Arc<GoogleEvidence>,
}

impl SynthesisSession {
    pub(super) fn contains(&self, id: &str) -> bool {
        self.ids.contains(id)
    }

    pub(super) fn dispatched(mut self, ids: std::collections::HashSet<String>) -> Self {
        self.ids = ids;
        PREFETCHED.with_borrow_mut(|slot| *slot = Arc::downgrade(&self.evidence));
        self
    }

    pub(super) fn prefetch(
        &mut self, project: &Path, model: &str, voice: &str, wants: &[crate::app::google::Want],
        send: impl FnOnce(&Path, &GoogleWriter<'_>) -> Result<(), String>,
    ) -> Result<(), String> {
        // The writer knows the samples and the order. An aggregate report,
        // a price or a later read of the mutable cache proves neither.
        let mut requests = std::collections::BTreeMap::new();
        for want in wants {
            let path = google_path(model, voice, &want.text, &want.style, want.n);
            let order = google_order(model, voice, &want.text, &want.style, want.n);
            recover_google(project, &path, order)?;
            let entry = requests.entry(path).or_insert(Some(order));
            if *entry != Some(order) {
                *entry = None;
            }
        }
        let pending = project.join("cloud").join("google-batch.json").try_exists().map_err(|e| e.to_string())?;
        let observed = Mutex::new(GoogleEvidence::new());
        send(project, &|want, samples| {
            if pending || samples.is_empty() {
                return;
            }
            let path = google_path(model, voice, &want.text, &want.style, want.n);
            let order = google_order(model, voice, &want.text, &want.style, want.n);
            if requests.get(&path) == Some(&Some(order)) {
                let hash = sample_digest(samples);
                observed.lock().unwrap_or_else(|e| e.into_inner()).insert((project.to_owned(), order), hash);
            }
        })?;
        self.evidence = Arc::new(observed.into_inner().map_err(|e| e.to_string())?);
        Ok(())
    }
}

// One digest of the encoded mono request must cover every phrase of the
// winning render, including phrases generated from a host cache hit.
#[derive(Clone, Copy, Default)]
pub(super) enum HostReference {
    #[default]
    NoPhrase,
    Used(blake3::Hash),
    Uncertain,
}

impl HostReference {
    pub(super) fn observe(&mut self, digest: Option<blake3::Hash>) {
        *self = match (*self, digest) {
            (Self::NoPhrase, Some(hash)) => Self::Used(hash),
            (Self::Used(previous), Some(hash)) if previous == hash => Self::Used(hash),
            _ => Self::Uncertain,
        };
    }
}

pub(super) struct Attempt {
    app_version: String,
    engine: String,
    model: String,
    weights: WeightOrigin,
    binding: Option<Binding>,
    manifest_revisions: Vec<String>,
    provider_speed: Option<f64>,
    uncertain_request: bool,
    direct_google: GoogleEvidence,
    pub(super) host_reference: HostReference,
    voice: VoiceOrigin,
    language: Option<String>,
    direction_digest: Option<String>,
}

impl Attempt {
    pub(super) fn local(
        root: &Path, engine: &str, tag: &str, voice: VoiceOrigin, language: &str, direction: Option<&str>,
    ) -> Result<Self, String> {
        if tag.split(':').next() != Some(engine) {
            return Err(t!("render-model-changed"));
        }
        let preset = matches!(voice, VoiceOrigin::Preset { .. });
        let files = manifest_files(root, engine, tag, preset);
        let mut revisions = Vec::new();
        for (_, file) in &files {
            if let Some(commit) = file.url.split_once("/resolve/").and_then(|(_, rest)| rest.split_once('/'))
                .and_then(|(commit, _)| revision(commit))
            {
                if !revisions.contains(&commit) {
                    revisions.push(commit);
                }
            }
        }
        let model = match tag.split_once(':') {
            None if tag == models::DRAMA_TTS => tag.to_string(),
            Some((id, "q8_0" | "q6_k" | "q4_k_m" | "Q8_0" | "Q4_K_M" | "int8")) if id == engine => tag.to_string(),
            _ => digest(tag),
        };
        let style = direction.filter(|_| engine == models::DRAMA_TTS).map(drama_style);
        let direction = style.as_deref().or_else(|| direction.filter(|_| preset && qwen_tts::is_engine(engine)));
        let language = match engine {
            supertonic::ENGINE if !supertonic::LANGS.contains(&language) => "na",
            supertonic::ENGINE | audio8::ENGINE => language,
            id if qwen_tts::is_engine(id) && qwen_tts::lang_name(language).is_some() => language,
            _ => "",
        };
        let mut attempt = Self::new(engine, model, WeightOrigin::Unknown, voice, language, direction);
        attempt.binding = Binding::capture(root, engine, tag, preset, &files)?;
        attempt.manifest_revisions = revisions;
        Ok(attempt)
    }

    pub(super) fn bound(&mut self, checked_tag: Option<&str>) -> Result<(), String> {
        if let (Some(binding), Some(tag)) = (&mut self.binding, checked_tag) {
            binding.bound(tag)?;
        } else {
            self.binding = None;
        }
        Ok(())
    }

    pub(super) fn set_reference(&mut self, sent: Option<&Path>, library: Option<&RenderVoice>, continued: bool) -> Result<(), String> {
        self.voice = local_voice(None, sent, library, continued)?;
        Ok(())
    }

    pub(super) fn cloud(provider: &str, model: &str, voice: Option<&str>, direction: &str) -> Self {
        let model = if TakeOrigin::cloud_model_id(model) && crate::integrations::cloud_voices::list(model).is_some() {
            model.to_string()
        } else {
            digest(model)
        };
        let voice = VoiceOrigin::Cloud { id: voice.map(digest) };
        let direct = matches!(provider, "google" | "openrouter");
        // Only catalogue requests can carry an explicit language, via catalog_controls.
        Self::new(provider, model, WeightOrigin::NotApplicable, voice, "", direct.then_some(direction))
    }

    pub(super) fn catalog_controls(&mut self, values: &serde_json::Map<String, serde_json::Value>) {
        if !matches!(self.engine.as_str(), "fal" | "runware") {
            return;
        }
        // The provider also accepts speaker. This is evidence about the submitted
        // form, not a new voice selection for the dictionary or synthesis key.
        if let VoiceOrigin::Cloud { id } = &mut self.voice {
            let speaker = match values.get("speaker") {
                Some(serde_json::Value::String(s)) if !s.trim().is_empty() => Some(digest(s)),
                Some(serde_json::Value::Number(n)) => Some(digest(&n.to_string())),
                _ => None,
            };
            if let Some(speaker) = speaker {
                *id = id.as_ref().is_none_or(|other| other == &speaker).then_some(speaker);
            }
        }
        let mut languages = ["language", "language_code", "languageCode", "lang", "language_id", "languageId"]
            .into_iter().filter_map(|key| values.get(key))
            .map(|v| v.as_str().and_then(|s| TakeOrigin::language_code(s.trim())));
        let first = languages.next().flatten();
        self.language = if languages.all(|code| code == first) { first } else { None };
        self.provider_speed = ["speed", "speaking_rate", "speakingRate", "speech_rate", "speechRate"]
            .iter().find_map(|key| values.get(*key).and_then(|v| {
                v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())
            }).filter(|n| n.is_finite() && *n > 0.0));
        let mut controls = blake3::Hasher::new();
        for key in ["style", "voice_style", "voiceStyle", "emotion", "instructions", "style_strength", "styleStrength"] {
            if let Some(value) = values.get(key).filter(|v| v.is_string() || v.is_number()) {
                controls.update(key.as_bytes());
                controls.update(value.to_string().as_bytes());
                self.direction_digest = Some(format!("blake3:{}", controls.finalize().to_hex()));
            }
        }
    }

    pub(super) fn google_phrase(
        &mut self, project: &Path, model: &str, voice: &str, text: &str, style: &str, n: u32,
        send: impl FnOnce(&Path) -> Result<(Vec<f32>, Option<f64>), String>,
    ) -> Result<(Vec<f32>, Option<f64>), String> {
        // Neither google_speech::key_of nor a price authenticates a cached WAV.
        let relative = google_path(model, voice, text, style, n);
        let cached = project.join(&relative);
        let order = (project.to_owned(), google_order(model, voice, text, style, n));
        let pending = recover_google(project, &relative, order.1)?;
        #[cfg(test)]
        let send = |dir: &Path| {
            let Some(mock) = super::cloud_order_tests::PHRASE.take() else { return send(dir) };
            let response = mock(voice, text, style, n)?;
            if dir != project {
                let path = dir.join(&relative);
                std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
                crate::audio::wavio::write_mono_f32(&path, &response.0, super::SR)?;
            }
            Ok(response)
        };
        if cached.try_exists().map_err(|e| e.to_string())? {
            let expected = self.direct_google.get(&order).copied().or_else(|| {
                PREFETCHED.with_borrow(|slot| slot.upgrade().and_then(|map| map.get(&order).copied()))
            });
            let response = send(project)?;
            self.uncertain_request |= expected.is_none_or(|hash| hash != sample_digest(&response.0));
            return Ok(response);
        }

        // phrase does its own lookup. A concurrent cache fill must not turn
        // a miss into an unwitnessed hit. Preserve its failed-order veto and
        // publish the response to the usual cache only after the direct call.
        let cache = cached.parent().expect("Google cache directory");
        std::fs::create_dir_all(cache).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&pending).map_err(|e| e.to_string())?;
        let _cleanup = GooglePending(&pending);
        let private = tempfile::tempdir_in(&pending).map_err(|e| e.to_string())?;
        let failed = Path::new("cloud").join("google-failed.json");
        if project.join(&failed).try_exists().map_err(|e| e.to_string())? {
            std::fs::create_dir(private.path().join("cloud")).map_err(|e| e.to_string())?;
            std::fs::copy(project.join(&failed), private.path().join(&failed)).map_err(|e| e.to_string())?;
        }
        let staged = private.path().join(&relative);
        let writing = File::create_new(private.path().join(".writing")).map_err(|e| e.to_string())?;
        writing.try_lock().map_err(|e| e.to_string())?;
        let response = match send(private.path()) {
            Ok(response) => response,
            Err(error) => {
                if !matches!(staged.try_exists(), Ok(false)) {
                    let _ = private.keep();
                    completed_google_wav(&staged).map_err(|e| format!("{error}; {e}"))?;
                }
                return Err(error);
            }
        };
        if let Err(error) = std::fs::rename(staged, cached) {
            let _ = private.keep();
            return Err(error.to_string());
        }
        drop(writing);
        private.close().map_err(|e| e.to_string())?;
        self.direct_google.insert(order, sample_digest(&response.0));
        Ok(response)
    }

    pub(super) fn catalog_submission(&mut self, submitted: Option<bool>) {
        self.uncertain_request |= submitted != Some(true);
    }

    // Inspect the winning requests after adaptation, never the original script.
    // Include control positions so moving a scope changes its identity, but do
    // not hash or retain the words it covers.
    pub(super) fn delivery(&mut self, sent: &str) {
        use std::sync::LazyLock;
        static DRAMA: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r"</?[a-z][a-z -]{0,30}>|\[\p{L}[\p{L} '-]{0,38}\]").expect("Drama controls")
        });
        static HIGGS: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r"<\|\w+:\w+\|>").expect("Higgs controls")
        });
        static SUPER: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r"<(?:laugh|breath|sigh)>").expect("Supertonic events")
        });
        let controls = match self.engine.as_str() {
            models::DRAMA_TTS => &DRAMA,
            acpp::HIGGS => &HIGGS,
            supertonic::ENGINE => &SUPER,
            _ => return,
        };
        let mut hash = blake3::Hasher::new();
        if let Some(instruction) = &self.direction_digest {
            hash.update(instruction.as_bytes());
        }
        let mut end = 0;
        let mut position = 0u64;
        for control in controls.find_iter(sent) {
            position += sent[end..control.start()].chars().count() as u64;
            hash.update(&position.to_le_bytes());
            hash.update(control.as_str().as_bytes());
            end = control.end();
        }
        if end != 0 {
            self.direction_digest = Some(format!("blake3:{}", hash.finalize().to_hex()));
        }
    }

    fn new(
        engine: &str, model: String, weights: WeightOrigin, voice: VoiceOrigin,
        language: &str, direction: Option<&str>,
    ) -> Self {
        Self {
            app_version: crate::app::service::app_version().to_string(),
            engine: engine.to_string(), model, weights, voice, binding: None,
            manifest_revisions: Vec::new(), provider_speed: None, uncertain_request: false,
            direct_google: GoogleEvidence::new(),
            host_reference: HostReference::default(),
            language: TakeOrigin::language_code(language),
            direction_digest: direction.map(str::trim).filter(|s| !s.is_empty()).map(digest),
        }
    }

    pub(super) fn finish(
        mut self, reference: Option<&Path>, engine_speed: Option<f64>, rates: Vec<(f64, usize)>, fit_stretch: f64,
    ) -> Result<TakeOrigin, String> {
        if self.uncertain_request || rates.is_empty() {
            return Ok(TakeOrigin::Partial);
        }
        let used = match &self.voice {
            VoiceOrigin::OwnRef { audio_revision } | VoiceOrigin::Continuation { audio_revision } => Some(audio_revision),
            VoiceOrigin::Library { reference_revision, .. } => Some(reference_revision),
            _ => None,
        };
        // Qwen's host decodes again into its own sample cache. Matching the
        // guarded reconstruction alone cannot attest to those sent samples.
        if reference.map(audio_revision).transpose()?.as_ref() != used
            || (reference.is_some() && qwen_tts::is_engine(&self.engine)
                && !matches!(self.host_reference, HostReference::Used(hash)
                    if used.is_some_and(|revision| revision.as_str() == hash.to_hex().as_str())))
        {
            self.voice = VoiceOrigin::Unknown;
        }
        if let Some(binding) = self.binding {
            self.weights = binding.finish()?;
        }
        let (rates, rate_chars) = rates.into_iter().unzip();
        Ok(TakeOrigin::Rendered {
            app_version: self.app_version, engine: self.engine, model: self.model,
            weights: self.weights, manifest_revisions: self.manifest_revisions,
            voice: self.voice, language: self.language, direction_digest: self.direction_digest,
            engine_speed: engine_speed.or(self.provider_speed), rates, rate_chars, fit_stretch,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{add_take, block_key, cloud_order_tests, cloud_request, comparison_side, engine_tag, RequestWords};
    use crate::speech::{api, project as sp};
    use crate::voices::{self, VoiceCard};
    use serde_json::json;
    use std::fs;

    #[test]
    fn voxcpm_keeps_the_rendered_recording_without_requesting_a_transcript() {
        use super::super::{synth_block, voxcpm_tests, SpeechPaths, SR, VOXCPM};
        use speech_engines::voxcpm;

        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: root.path().into(), workspace: root.path().join("workspace"),
            models_root: root.path().join("models"), voices_dir: root.path().join("voices"),
        };
        fs::create_dir_all(voxcpm::dir(&p.models_root)).unwrap();
        fs::write(voxcpm::gguf(&p.models_root), b"GGUFone").unwrap();
        fs::write(p.models_root.join("active.json"), r#"{"tts_backend":"cpu"}"#).unwrap();
        fs::create_dir_all(&p.voices_dir).unwrap();
        let path = p.voices_dir.join("Anna.wav");
        crate::audio::wavio::write_mono_f32(&path, &vec![0.1; SR as usize], SR).unwrap();
        let revision = audio_revision(&path).unwrap();
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.engine = VOXCPM.into();
        project.settings.voice = Some("Anna".into());
        project.settings.lang = "en".into();
        project.settings.auto_stress = false;
        let pid = sp::new_id();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        voxcpm_tests::DISPATCH.set(Some(Box::new(|_| Box::new(|req| {
            assert!(req.ref_wav.unwrap().is_file());
            assert!(req.ref_text.is_none());
            Ok(crate::engines::tts_host::Synth {
                samples: vec![0.2; 9600], sr: 48_000, seed: 17, temperature: 0.0, seconds: 0.1,
                defects: Vec::new(), flawed: None, reference_digest: None,
            })
        }))));
        let block = project.blocks().next().unwrap();
        let (_, _, take) = synth_block(&p, &pid, &project, block, 1).unwrap();
        fs::remove_file(path).unwrap();
        assert!(matches!(take.origin, Some(TakeOrigin::Rendered {
            engine, voice: VoiceOrigin::Library { audio_revision, .. }, ..
        }) if engine == VOXCPM && audio_revision == revision));
    }

    #[test]
    fn receipt_must_match_the_parsed_snapshot_card() {
        voices::receipt_cannot_validate_a_different_parsed_card();
    }

    fn receipt(dir: &Path, name: &str) -> PathBuf {
        let work = dir.join(".work");
        fs::create_dir_all(&work).unwrap();
        let mut files = std::collections::BTreeMap::new();
        for ext in ["wav", "json"] {
            let file = format!("{name}.{ext}");
            let sha = crate::setup::sha256_file(&dir.join(&file), &|| false).unwrap().unwrap();
            files.insert(file, sha);
        }
        let path = work.join(format!("{name}.snapshot"));
        fs::write(&path, serde_json::to_vec(&files).unwrap()).unwrap();
        path
    }

    #[test]
    fn download_requires_the_same_audio_and_card_even_when_the_bundle_is_cached() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let audio = dir.join("A.wav");
        fs::write(&audio, b"one").unwrap();
        let card = VoiceCard {
            source_revision: Some("a".repeat(40)), license: "CC-BY-4.0".into(), ..Default::default()
        };
        voices::write_card(dir, "A", &card).unwrap();
        let read = || {
            let source = RenderVoice::capture(dir, "A").unwrap();
            let voice = local_voice(None, Some(source.audio()), Some(&source), false).unwrap();
            let VoiceOrigin::Library { audio_revision, source_revision, restrictions, .. } = voice
                else { panic!("expected library") };
            assert_eq!(audio_revision, crate::voices::audio_revision(&audio).unwrap());
            (source_revision, restrictions)
        };
        let unknown = (None, Restrictions::Unknown);
        let declared = (None, Restrictions::DeclaredAttribution);
        assert_eq!(read(), declared);
        let proof = receipt(dir, "A");
        assert_eq!(read(), (card.source_revision.clone(), Restrictions::Attribution));
        fs::write(&audio, b"two").unwrap();
        assert_eq!(read(), unknown);
        fs::write(&audio, b"one").unwrap();
        voices::write_card(dir, "A", &VoiceCard { license: "CC-BY-NC-4.0".into(), ..card.clone() }).unwrap();
        assert_eq!(read(), (None, Restrictions::DeclaredNonCommercial));
        fs::write(&audio, b"two").unwrap();
        assert_eq!(read(), unknown);
        fs::write(&audio, b"one").unwrap();
        voices::write_card(dir, "A", &card).unwrap();
        fs::write(&proof, "invalid").unwrap();
        assert_eq!(read(), declared);
        fs::remove_file(proof).unwrap();
        assert_eq!(read(), declared);
        voices::write_card(dir, "A", &VoiceCard {
            source_revision: None, license: "CC-BY-NC-4.0".into(), ..card
        }).unwrap();
        assert_eq!(read(), (None, Restrictions::DeclaredNonCommercial));
    }

    #[test]
    fn automatic_transcription_preserves_only_the_witnessed_download() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join("A.wav"), b"original").unwrap();
        let card = VoiceCard {
            source_revision: Some("a".repeat(40)), license: "CC-BY-4.0".into(), ..Default::default()
        };
        voices::write_card(dir, "A", &card).unwrap();
        receipt(dir, "A");
        voices::auto_transcript(dir, "A", "PRIVATE_SAMPLE").unwrap();
        let auto = voices::get(dir, "A").unwrap().card;
        assert!(auto.transcript_auto);
        voices::rename(dir, "A", "B").unwrap();
        let capture = || RenderVoice::capture(dir, "B").unwrap();
        for _ in 0..2 {
            let source = capture();
            assert_eq!(source.confirmed_revision(), card.source_revision.as_deref());
            assert_eq!(source.terms(), Some(("CC-BY-4.0", false)));
        }
        voices::write_card(dir, "B", &VoiceCard { source_revision: Some("b".repeat(40)), ..auto.clone() }).unwrap();
        assert_eq!(capture().confirmed_revision(), None);
        voices::write_card(dir, "B", &VoiceCard { license: "CC-BY-NC-4.0".into(), ..auto.clone() }).unwrap();
        assert_eq!(capture().terms(), Some(("CC-BY-NC-4.0", true)));
        voices::write_card(dir, "B", &auto).unwrap();
        fs::write(dir.join("B.wav"), b"replaced").unwrap();
        let replaced = capture();
        assert_eq!(replaced.confirmed_revision(), None);
        assert_eq!(replaced.terms(), None);
    }

    #[cfg(windows)]
    #[test]
    fn unavailable_receipts_do_not_block_a_renamed_voice() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join("Z.wav"), b"recording").unwrap();
        let revision = "a".repeat(40);
        voices::write_card(dir, "Z", &VoiceCard {
            source_revision: Some(revision.clone()), ..Default::default()
        }).unwrap();
        let proof = receipt(dir, "Z");
        voices::rename(dir, "Z", "B").unwrap();
        let locked = dir.join(".work/A.snapshot");
        fs::write(&locked, "{}").unwrap();
        let _unrelated = File::options().read(true).share_mode(0).open(&locked).unwrap();
        let capture = || RenderVoice::capture(dir, "B").unwrap();
        assert_eq!(capture().confirmed_revision(), Some(revision.as_str()));
        let own = File::options().read(true).share_mode(0).open(&proof).unwrap();
        assert_eq!(capture().confirmed_revision(), None);
        drop(own);
        assert_eq!(capture().confirmed_revision(), Some(revision.as_str()));
    }

    #[test]
    fn a_reused_name_does_not_hide_the_renamed_download_receipt() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        for (name, revision, license) in [("A", "a", "CC-BY-4.0"), ("B", "b", "CC-BY-NC-4.0")] {
            fs::write(dir.join(format!("{name}.wav")), name).unwrap();
            voices::write_card(dir, name, &VoiceCard {
                source_revision: Some(revision.repeat(40)), license: license.into(), ..Default::default()
            }).unwrap();
            receipt(dir, name);
        }
        voices::rename(dir, "A", "C").unwrap();
        voices::rename(dir, "B", "A").unwrap();
        for (name, revision, expected) in [("C", "a", Restrictions::Attribution), ("A", "b", Restrictions::NonCommercial)] {
            let voice = RenderVoice::capture(dir, name).unwrap();
            let origin = local_voice(None, Some(voice.audio()), Some(&voice), false).unwrap();
            let VoiceOrigin::Library { source_revision, restrictions, .. } = origin else { panic!() };
            assert_eq!(source_revision, Some(revision.repeat(40)));
            assert_eq!(restrictions, expected);
        }
    }

    #[test]
    fn another_downloads_audio_cannot_validate_terms_of_a_mismatched_card() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        for (name, license) in [("A", "CC-BY-4.0"), ("B", "CC-BY-NC-4.0")] {
            fs::write(dir.join(format!("{name}.wav")), name).unwrap();
            voices::write_card(dir, name, &VoiceCard {
                source_revision: Some(name.repeat(40)), license: license.into(), ..Default::default()
            }).unwrap();
            receipt(dir, name);
        }
        fs::copy(dir.join("B.wav"), dir.join("A.wav")).unwrap();
        let check = |name| {
            let voice = RenderVoice::capture(dir, name).unwrap();
            assert_eq!(voice.terms(), None);
            assert_eq!(voice.confirmed_revision(), None);
        };
        check("A");
        voices::rename(dir, "A", "C").unwrap();
        check("C");
    }

    #[test]
    fn matching_audio_outweighs_a_stale_receipt_for_a_renamed_edited_download() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        for name in ["A", "B"] {
            fs::write(dir.join(format!("{name}.wav")), name).unwrap();
            voices::write_card(dir, name, &VoiceCard {
                source_revision: Some(name.repeat(40)), ..Default::default()
            }).unwrap();
            receipt(dir, name);
        }
        let mut card = voices::get(dir, "B").unwrap().card;
        card.license = "CC-BY-NC-4.0".into();
        voices::write_card(dir, "B", &card).unwrap();
        voices::rename(dir, "A", "C").unwrap();
        voices::rename(dir, "B", "A").unwrap();
        let voice = RenderVoice::capture(dir, "A").unwrap();
        assert_eq!(voice.terms(), Some(("CC-BY-NC-4.0", true)));
        assert_eq!(voice.confirmed_revision(), None);
    }

    #[test]
    fn library_revision_is_the_guarded_recording_not_a_later_path_read() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join("A.wav"), b"original").unwrap();
        voices::write_card(dir, "A", &VoiceCard {
            source_revision: Some("a".repeat(40)), ..Default::default()
        }).unwrap();
        receipt(dir, "A");
        let voice = RenderVoice::capture(dir, "A").unwrap();
        let piece = dir.join("piece.wav");
        fs::write(&piece, b"prepared").unwrap();
        let original = audio_revision(voice.audio()).unwrap();
        voice.verify("A").unwrap();
        fs::write(voice.audio(), b"substitution").unwrap();
        let origin = local_voice(None, Some(&piece), Some(&voice), false).unwrap();
        let VoiceOrigin::Library { audio_revision, source_revision, .. } = origin else { panic!() };
        assert_eq!(audio_revision, original);
        assert_eq!(source_revision, Some("a".repeat(40)));
    }

    #[test]
    fn unrelated_download_at_a_reused_name_does_not_cancel_declared_terms() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join("A.wav"), b"download").unwrap();
        voices::write_card(dir, "A", &VoiceCard {
            source_revision: Some("a".repeat(40)), license: "CC-BY-4.0".into(), ..Default::default()
        }).unwrap();
        receipt(dir, "A");
        voices::rename(dir, "A", "C").unwrap();
        fs::write(dir.join("B.wav"), b"local").unwrap();
        voices::write_card(dir, "B", &VoiceCard {
            license: "CC-BY-NC-4.0".into(), ..Default::default()
        }).unwrap();
        voices::rename(dir, "B", "A").unwrap();
        let source = RenderVoice::capture(dir, "A").unwrap();
        assert_eq!(source.confirmed_revision(), None);
        assert_eq!(source.terms(), Some(("CC-BY-NC-4.0", true)));
    }

    #[test]
    fn initial_piece_cannot_be_prepared_from_a_temporarily_substituted_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join("A.wav"), b"good").unwrap();
        voices::write_card(dir, "A", &VoiceCard {
            source_revision: Some("a".repeat(40)), ..Default::default()
        }).unwrap();
        receipt(dir, "A");
        let result = RenderVoice::capture_with(dir, "A", Some((12.0, 1)), |source, _, _, _| {
            let audio = source.join("A.wav");
            let path = source.join(".piece.wav");
            #[cfg(unix)]
            std::thread::sleep(std::time::Duration::from_millis(10));
            let changed = fs::write(&audio, b"fake");
            #[cfg(windows)]
            assert!(changed.is_err());
            #[cfg(unix)]
            assert!(changed.is_ok());
            fs::copy(&audio, &path).unwrap();
            if changed.is_ok() {
                fs::write(&audio, b"good").unwrap();
            }
            Ok((path, None))
        });
        #[cfg(windows)]
        assert_eq!(fs::read(result.unwrap().piece().0).unwrap(), b"good");
        #[cfg(unix)]
        assert!(result.is_err());
    }

    #[test]
    fn live_voice_lock_covers_snapshot_admission_including_warm_hits() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join("A.wav"), b"original").unwrap();
        voices::write_transcript(dir, "A", "reference").unwrap();
        voices::write_words(dir, "A", &[]).unwrap();
        let paths = voices::VoicePaths {
            repo_root: dir.into(), models_root: dir.join("models"), voices_dir: dir.into(),
        };
        voices::write_card(dir, "A", &VoiceCard {
            license: "CC-BY-4.0".into(), rotate: false, ..Default::default()
        }).unwrap();
        fs::create_dir_all(dir.join(".work")).unwrap();
        let writer = File::options().read(true).write(true).create(true).truncate(false)
            .open(dir.join(".work/A.lock")).unwrap();
        let capture = |n| RenderVoice::for_synthesis(&paths, "A", "en", 10.0, n, |source, _, _, _| {
            assert!(matches!(writer.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
            let piece = source.join(".piece.wav");
            fs::write(&piece, b"cut").unwrap();
            Ok((piece, voices::read_transcript(source, "A")))
        });
        writer.try_lock().unwrap();
        for ext in ["json", "txt"] {
            fs::rename(dir.join(format!("A.{ext}")), dir.join(format!("pending.{ext}"))).unwrap();
        }
        assert!(capture(1).is_err());
        for ext in ["json", "txt"] {
            fs::rename(dir.join(format!("pending.{ext}")), dir.join(format!("A.{ext}"))).unwrap();
        }
        writer.unlock().unwrap();
        let first = capture(1).unwrap();
        assert_eq!(first.terms(), Some(("CC-BY-4.0", true)));
        assert_eq!(first.piece().1.as_deref(), Some("reference"));
        writer.try_lock().unwrap();
        assert!(capture(2).is_err());
        writer.unlock().unwrap();
        voices::LIVE_REVISION_READS.set(0);
        assert_eq!(capture(2).unwrap().piece(), first.piece());
        assert_eq!(voices::LIVE_REVISION_READS.get(), 1);
        fs::write(dir.join("A.wav"), b"replaced").unwrap();
        let next = capture(3).unwrap();
        assert_ne!(next.audio(), first.audio());
        assert_eq!(fs::read(next.audio()).unwrap(), b"replaced");
        assert_eq!(fs::read(first.audio()).unwrap(), b"original");
    }

    #[test]
    fn warm_piece_retains_the_recording_guard_but_rechecks_download_receipts() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let revision = "a".repeat(40);
        fs::write(dir.join("A.wav"), b"original").unwrap();
        voices::write_card(dir, "A", &VoiceCard {
            source_revision: Some(revision.clone()), license: "CC-BY-4.0".into(),
            rotate: false, ..Default::default()
        }).unwrap();
        let proof = receipt(dir, "A");
        let first = RenderVoice::capture_with(dir, "A", Some((12.0, 1)), |source, _, _, _| {
            let path = source.join(".piece.wav");
            fs::write(&path, b"cut").unwrap();
            Ok((path, None))
        }).unwrap();
        let reuse = || RenderVoice::capture_with(dir, "A", Some((12.0, 2)), |_, _, _, _| {
            panic!("unchanged recording was prepared again")
        });
        assert_eq!(first.confirmed_revision(), Some(revision.as_str()));
        fs::remove_file(proof).unwrap();
        let second = reuse().unwrap();
        assert_eq!(first.audio(), second.audio());
        assert_eq!(second.confirmed_revision(), None);
        assert_eq!(second.terms(), Some(("CC-BY-4.0", true)));
        receipt(dir, "A");
        assert_eq!(reuse().unwrap().confirmed_revision(), Some(revision.as_str()));
        let write = fs::write(first.audio(), b"replaced");
        #[cfg(windows)]
        {
            assert!(write.is_err());
            first.verify("A").unwrap();
        }
        #[cfg(unix)]
        {
            write.unwrap();
            assert!(first.verify("A").is_err());
            assert!(reuse().is_err());
        }
    }

    #[test]
    fn last_render_releases_the_entire_private_voice_bundle() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join("A.wav"), b"original").unwrap();
        voices::write_transcript(dir, "A", "private transcript").unwrap();
        voices::write_card(dir, "A", &VoiceCard { license: "private".into(), ..Default::default() }).unwrap();
        let capture = || RenderVoice::capture_with(dir, "A", Some((12.0, 1)), |source, _, _, _| {
            let piece = source.join(".piece.wav");
            fs::write(&piece, b"cut").unwrap();
            Ok((piece, None))
        }).unwrap();
        let first = capture();
        let second = capture();
        let private = first.audio().parent().unwrap().to_owned();
        assert_eq!(first.audio(), second.audio());
        for name in ["A.wav", "A.txt", "A.json"] {
            assert!(private.join(name).is_file());
            fs::remove_file(dir.join(name)).unwrap();
        }
        drop(first);
        assert_eq!(fs::read(second.audio()).unwrap(), b"original");
        let piece = second.piece().0;
        drop(second);
        assert!(!private.exists());
        assert!(!piece.exists());
    }

    #[test]
    fn initial_library_piece_must_match_an_independent_cut() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join("A.wav"), b"original recording").unwrap();
        voices::write_card(dir, "A", &VoiceCard {
            source_revision: Some("a".repeat(40)), license: "CC-BY-4.0".into(), ..Default::default()
        }).unwrap();
        receipt(dir, "A");
        for replace in [1, 2] {
            let calls = std::cell::Cell::new(0);
            let result = RenderVoice::capture_with(dir, "A", Some((12.0, 1)), |source, _, _, _| {
                calls.set(calls.get() + 1);
                let path = source.join(".piece.wav");
                let raw = fs::read(source.join("A.wav")).unwrap();
                fs::write(&path, &raw[..8]).unwrap();
                if calls.get() == replace {
                    fs::write(&path, b"replaced").unwrap();
                }
                Ok((path, None))
            });
            assert_eq!(calls.get(), 2);
            assert!(result.is_err());
        }
    }

    #[test]
    fn a_substituted_library_piece_is_rebuilt_before_using_the_download_card() {
        fn prepare(dir: &Path, name: &str, _: f64, _: u32) -> Result<(PathBuf, Option<String>), String> {
            let cache = dir.join(".work/refs");
            fs::create_dir_all(&cache).unwrap();
            let wav = cache.join("piece.wav");
            let txt = cache.join("piece.txt");
            if !wav.is_file() {
                let recording = fs::read(dir.join(format!("{name}.wav"))).unwrap();
                fs::write(&wav, &recording[..4]).unwrap();
                fs::write(&txt, "original").unwrap();
            }
            Ok((wav, Some(fs::read_to_string(txt).unwrap())))
        }
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join("A.wav"), b"good recording").unwrap();
        voices::write_card(dir, "A", &VoiceCard {
            source_revision: Some("a".repeat(40)), license: "CC-BY-4.0".into(), ..Default::default()
        }).unwrap();
        receipt(dir, "A");
        let capture = |n| RenderVoice::capture_with(dir, "A", Some((12.0, n)), prepare).unwrap();
        let first = capture(1);
        let (piece, _) = first.piece();
        let original = audio_revision(&piece).unwrap();
        let witnessed = first.piece_revision();
        assert_eq!(witnessed, original);
        let drama = EngineReference::capture(dir, models::DRAMA_TTS, &piece, Some(witnessed), |_, _| panic!()).unwrap();
        assert_ne!(drama.input, piece);
        fs::write(&piece, b"fake").unwrap();
        for engine in [models::DRAMA_TTS, acpp::HIGGS, audio8::ENGINE, qwen_tts::ENGINE] {
            assert!(EngineReference::capture(dir, engine, &piece, Some(witnessed), |_, _| panic!()).is_err());
        }
        assert!(EngineReference::qwen(&piece, original.clone(), |_, _, _, _| panic!()).is_err());
        assert_eq!(fs::read(&drama.input).unwrap(), b"good");
        fs::write(&piece, b"good").unwrap();
        first.verify("A").unwrap();
        drama.verify().unwrap();
        assert_eq!(capture(2).piece().0, piece);
        fs::write(piece.with_extension("txt"), "substituted").unwrap();
        assert_eq!(capture(3).piece().1.as_deref(), Some("original"));
        let stamp = piece.metadata().unwrap().modified().unwrap();
        fs::write(&piece, b"fake").unwrap();
        File::options().write(true).open(&piece).unwrap().set_modified(stamp).unwrap();
        assert!(first.verify("A").is_err());
        let next = capture(4);
        let (rebuilt, _) = next.piece();
        assert_ne!(rebuilt, piece);
        assert_eq!(fs::read(&rebuilt).unwrap(), b"good");
        let voice = local_voice(None, Some(&rebuilt), Some(&next), false).unwrap();
        let VoiceOrigin::Library { reference_revision, source_revision, restrictions, .. } = voice else { panic!() };
        assert_eq!(reference_revision, original);
        assert_eq!(source_revision, Some("a".repeat(40)));
        assert_eq!(restrictions, Restrictions::Attribution);
    }

    #[test]
    fn library_uses_the_captured_bundle_and_the_piece_that_was_sent() {
        let root = tempfile::tempdir().unwrap();
        let voices = root.path();
        let name = "PRIVATE_SPEAKER";
        let card = VoiceCard {
            source: "https://PRIVATE_SOURCE".into(), consent: "PRIVATE_CONSENT".into(),
            display: "PRIVATE_NAME".into(), description: "PRIVATE_NOTE".into(),
            source_revision: Some("a".repeat(40)), license: "CC-BY-NC-4.0".into(),
            ..Default::default()
        };
        fs::write(voices.join(format!("{name}.wav")), b"original").unwrap();
        fs::write(voices.join(format!("{name}.txt")), "PRIVATE_TRANSCRIPT").unwrap();
        voices::write_card(voices, name, &card).unwrap();
        receipt(voices, name);
        let first = RenderVoice::capture(voices, name).unwrap();
        let cached = RenderVoice::capture(voices, name).unwrap();
        assert_eq!(cached.audio(), first.audio());
        let piece = voices.join("PRIVATE_CUT.wav");
        fs::write(&piece, b"piece one").unwrap();
        let voice = local_voice(None, Some(&piece), Some(&first), false).unwrap();
        let attempt = Attempt::local(voices, models::DRAMA_TTS, "drama3", voice.clone(), "ru", Some("PRIVATE_STYLE")).unwrap();
        voices::rename(voices, name, "Narrator").unwrap();
        let renamed = RenderVoice::capture(voices, "Narrator").unwrap();
        assert_eq!(local_voice(None, Some(&piece), Some(&renamed), false).unwrap(), voice);
        fs::write(voices.join("Narrator.wav"), b"replaced").unwrap();
        let stale = RenderVoice::capture(voices, "Narrator").unwrap();
        assert!(matches!(local_voice(None, Some(&piece), Some(&stale), false).unwrap(),
            VoiceOrigin::Library { source_revision: None, restrictions: Restrictions::Unknown, .. }));
        voices::write_card(voices, "Narrator", &VoiceCard {
            license: "PRIVATE_LICENSE".into(), source_revision: Some("PRIVATE_REV".into()), ..card
        }).unwrap();
        let origin = attempt.finish(Some(&piece), None, vec![(1.0, 1)], 1.0).unwrap();
        let saved = serde_json::to_value(&origin).unwrap();
        assert_eq!(saved["voice"]["audio_revision"], audio_revision(first.audio()).unwrap());
        assert_eq!(saved["voice"]["reference_revision"], audio_revision(&piece).unwrap());
        assert_eq!(saved["voice"]["source_revision"], "a".repeat(40));
        assert_eq!(saved["voice"]["restrictions"], "non_commercial");
        assert!(!saved.to_string().contains("PRIVATE"));
        let replacement = RenderVoice::capture(voices, "Narrator").unwrap();
        assert_ne!(replacement.audio(), renamed.audio());
        let next = local_voice(None, Some(&piece), Some(&replacement), false).unwrap();
        assert_ne!(voice, next);
        let next = serde_json::to_value(next).unwrap();
        assert_ne!(next["audio_revision"], saved["voice"]["audio_revision"]);
        assert!(next["source_revision"].is_null());
        assert!(!next.to_string().contains("PRIVATE"));
        assert_eq!(serde_json::from_value::<TakeOrigin>(saved).unwrap(), origin);
    }

    #[test]
    fn approved_audio_survives_a_project_rename_and_a_second_model_using_replaced_bytes() {
        let root = tempfile::tempdir().unwrap();
        let (paths, _) = cloud_order_tests::fixture(root.path());
        let pid = sp::new_id();
        let mut book = sp::from_text("Book", "One line.", "Reader");
        book.settings.engine = models::DRAMA_TTS.into();
        book.settings.lang = "en".into();
        book.settings.voice = Some("Old".into());
        fs::create_dir_all(&paths.voices_dir).unwrap();
        fs::write(paths.voices_dir.join("Old.wav"), b"one").unwrap();
        let render = |name: &str, engine: &str, tag: &str| {
            let source = RenderVoice::capture(&paths.voices_dir, name).unwrap();
            let voice = local_voice(None, Some(source.audio()), Some(&source), false).unwrap();
            Attempt::local(&paths.models_root, engine, tag, voice, "en", None).unwrap()
                .finish(Some(source.audio()), None, vec![(1.0, 1)], 1.0).unwrap()
        };
        let original = render("Old", models::DRAMA_TTS, "drama3");
        let key = block_key(&paths, &book, &book.chapters[0].blocks[0]).unwrap();
        let block = &mut book.chapters[0].blocks[0];
        block.active = Some(1);
        block.approved_take = Some(1);
        block.review = "approved".into();
        block.takes.push(sp::Take {
            n: 1, file: "one.flac".into(), source: "synth".into(), text: block.text.clone(), key,
            engine: models::DRAMA_TTS.into(), voice: "Old".into(), origin: Some(original.clone()), ..Default::default()
        });
        crate::speech::save(&paths.workspace, &pid, &book).unwrap();
        super::super::rename_voice(&paths, "Old", "Reader", || voices::rename(&paths.voices_dir, "Old", "Reader")).unwrap();
        fs::write(paths.voices_dir.join("Reader.wav"), b"two").unwrap();
        let second = render("Reader", audio8::ENGINE, "audio8:q8_0");
        crate::speech::edit(&paths.workspace, &pid, |project| {
            let block = &mut project.chapters[0].blocks[0];
            block.takes.push(sp::Take {
                n: 2, file: "two.flac".into(), source: "ab".into(), text: block.text.clone(),
                engine: "audio8:q8_0".into(), voice: "Reader".into(), origin: Some(second), ..Default::default()
            });
            block.takes.push(sp::Take { n: 3, file: "old.flac".into(), ..Default::default() });
        }).unwrap();
        let saved = crate::speech::load(&paths.workspace, &pid).unwrap();
        let b = &saved.chapters[0].blocks[0];
        assert!(sp::active_approved(b));
        assert_eq!(b.active, Some(1));
        assert_eq!(b.takes[0].voice, "Reader");
        assert_eq!(b.takes[0].origin.as_ref(), Some(&original));
        let takes = serde_json::to_value(&b.takes).unwrap();
        assert_ne!(takes[0]["origin"]["engine"], takes[1]["origin"]["engine"]);
        assert_ne!(takes[0]["origin"]["voice"]["audio_revision"], takes[1]["origin"]["voice"]["audio_revision"]);
        assert!(takes[2].get("origin").is_none());
    }

    #[test]
    fn audio_cpp_uses_the_prepared_revision_and_a_stable_input_across_snapshots() {
        use crate::audio::wavio;
        let root = tempfile::tempdir().unwrap();
        let repo = root.path();
        let audio = repo.join("A.wav");
        wavio::write_mono_f32(&audio, &[0.001; 4410], 44_100).unwrap();
        let library = RenderVoice::capture(repo, "A").unwrap();
        let raw = audio_revision(&audio).unwrap();
        let mut first_key = None;
        let mut checks = 0;
        let mut leases = Vec::new();
        for engine in [acpp::HIGGS, audio8::ENGINE] {
            let private = tempfile::tempdir().unwrap();
            let snapshot = private.path().join("sample.wav");
            fs::copy(&audio, &snapshot).unwrap();
            let reference = EngineReference::capture(repo, engine, &snapshot, Some(&raw), |cache, input| {
                let meta = input.metadata().unwrap();
                let key = (input.to_owned(), meta.len(), meta.modified().unwrap());
                let prepared = cache.join("prepared.wav");
                if cache != acpp::reference_cache(repo) {
                    checks += 1;
                    assert!(!prepared.exists());
                    wavio::write_mono_f32(&prepared, &[0.07; 2560], 24_000)?;
                } else if let Some(first) = &first_key {
                    assert_eq!(first, &key);
                    assert!(prepared.is_file());
                } else {
                    first_key = Some(key);
                    wavio::write_mono_f32(&prepared, &[0.07; 2560], 24_000)?;
                }
                Ok(prepared)
            }).unwrap();
            assert_eq!(audio_revision(&reference.input).unwrap(), raw);
            let used = audio_revision(&reference.sent).unwrap();
            assert_ne!(used, raw);
            let voice = local_voice(None, Some(&reference.sent), Some(&library), false).unwrap();
            let attempt = Attempt::local(repo, engine, &format!("{engine}:q8_0"), voice, "en", None).unwrap();
            let origin = attempt.finish(Some(&reference.sent), None, vec![(1.0, 1)], 1.0).unwrap();
            let saved = serde_json::to_value(origin).unwrap();
            assert_eq!(saved["voice"]["audio_revision"], raw);
            assert_eq!(saved["voice"]["reference_revision"], used);
            for continuation in [false, true] {
                let voice = local_voice(None, Some(&reference.sent), None, continuation).unwrap();
                assert_eq!(serde_json::to_value(voice).unwrap()["audio_revision"], used);
            }
            leases.push(reference);
        }
        assert_eq!(checks, 1, "warm reuse needs no new conversion");
        let (original, _, _) = first_key.unwrap();
        wavio::write_mono_f32(&audio, &[0.002; 4410], 44_100).unwrap();
        let changed = EngineReference::capture(repo, acpp::HIGGS, &audio, None, |_, input| {
            assert_ne!(input, original.as_path());
            Ok(input.to_owned())
        }).unwrap();
        assert_ne!(audio_revision(&changed.input).unwrap(), raw);
        assert_eq!(audio_revision(&original).unwrap(), raw);
        drop(leases);
        assert!(!original.exists());
    }

    #[test]
    fn explicit_comparison_voice_bypasses_the_recording_even_when_the_name_matches() {
        use super::super::comparison_input;
        let root = tempfile::tempdir().unwrap();
        let (paths, _) = cloud_order_tests::fixture(root.path());
        for one_voice in [true, false] {
            let mut project = sp::from_lines("Book", "First.\nSecond.", "N");
            project.settings.one_voice = one_voice;
            project.settings.auto_stress = false;
            project.settings.engine = "higgs".into();
            project.settings.voice = Some("Reader".into());
            project.settings.continuation = true;
            let blocks = &mut project.chapters[0].blocks;
            blocks[0].takes.push(sp::Take {
                n: 1, file: "first.flac".into(), duration: 1.0, ..Default::default()
            });
            blocks[0].active = Some(1);
            blocks[1].own_ref = Some(sp::OwnRef { file: "own.wav".into(), whole: true, ..Default::default() });
            let before = &project.chapters[0].blocks[1];
            let key = block_key(&paths, &project, before).unwrap();
            for voice in [None, Some("Reader"), Some("Other")] {
                let side = sp::AbSide {
                    engine: "higgs".into(), voice: voice.map(str::to_owned), ..Default::default()
                };
                let mut view = None;
                let (probe, mut batch, post_key) = comparison_input(&paths, &project, before, &key, &side, &mut view).unwrap();
                let mut picked = before.clone();
                picked.engine = Some(side.engine.clone());
                picked.voice = side.voice.clone().or_else(|| before.voice.clone());
                assert_eq!(post_key, block_key(&paths, &project, &picked).unwrap());
                assert_eq!(batch.project.voice_of(&probe).as_deref(), voice.or(Some("Reader")));
                assert_eq!(probe.own_ref.is_some(), voice.is_none());
                assert_eq!(sp::continuation_source(batch.project, &probe).is_some(), voice.is_none());
                assert_eq!(batch.sources.contains_key(before.id.as_str()), voice.is_none());
                let expected = block_key(&paths, batch.project, &probe).unwrap();
                assert_eq!(batch.key_with_active(&probe, None, None).0, expected);
                assert_eq!(expected == key, voice.is_none());
            }
            assert!(before.own_ref.is_some() && project.settings.continuation);
        }
    }

    #[test]
    fn comparison_overrides_single_voice_only_for_the_two_attempts() {
        use super::super::{compare_with, judged_takes, rename_voice, render_snapshot_tests::RENDER};
        let root = tempfile::tempdir().unwrap();
        let (p, _) = cloud_order_tests::fixture(root.path());
        let model = p.models_root.join("higgs-q8_0");
        fs::create_dir_all(&model).unwrap();
        fs::write(model.join("q8_0.gguf"), b"marker").unwrap();
        fs::write(p.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
        let mut project = sp::from_text("Book", "Hello.", "N");
        project.settings.one_voice = true;
        project.settings.auto_stress = false;
        project.settings.engine = supertonic::ENGINE.into();
        project.settings.voice = Some("F1".into());
        project.chapters[0].blocks[0].voice = Some("Hidden".into());
        let pid = sp::new_id();
        let id = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let before = crate::speech::load(&p.workspace, &pid).unwrap();
        fs::create_dir_all(&p.voices_dir).unwrap();
        fs::write(p.voices_dir.join("A.wav"), b"first").unwrap();
        fs::write(p.voices_dir.join("B.wav"), b"second").unwrap();
        let sides = ["A", "B"].map(|voice| sp::AbSide {
            engine: "higgs".into(), voice: Some(voice.into()), ..Default::default()
        });
        let keys = || sides.each_ref().map(|side| {
            let mut view = before.clone();
            view.settings.engine = side.engine.clone();
            view.settings.voice = side.voice.clone();
            block_key(&p, &view, &view.chapters[0].blocks[0]).unwrap()
        });
        let without_text = keys();
        let changed = p.voices_dir.join("A.wav");
        let stamp = fs::metadata(&changed).unwrap().modified().unwrap();
        let replaced = compare_with(&p, &pid, &id, &sides, &|_| {
            let path = changed.clone();
            RENDER.set(Some(Box::new(move |snapshot, n| {
                fs::write(&path, b"other").unwrap();
                File::options().write(true).open(&path).unwrap().set_modified(stamp).unwrap();
                Ok((vec![0.2; 4800], serde_json::Value::Null, sp::Take {
                    n, engine: snapshot.tag(), voice: "A".into(), origin: Some(TakeOrigin::Partial),
                    ..Default::default()
                }))
            })));
        }, |_, _| Ok(()), super::super::synth_local_captured);
        assert_eq!(replaced.unwrap_err(), t!("speech-fragment-edited"));
        assert!(crate::speech::load(&p.workspace, &pid).unwrap().chapters[0].blocks[0].takes.is_empty());
        fs::write(&changed, b"first").unwrap();
        File::options().write(true).open(&changed).unwrap().set_modified(stamp).unwrap();
        let restored = compare_with(&p, &pid, &id, &sides, &|_| {}, |_, _| Ok(()),
            |paths, _, _, _, n, _, _, snapshot| {
                fs::write(&changed, b"other").unwrap();
                File::options().write(true).open(&changed).unwrap().set_modified(stamp).unwrap();
                let captured = RenderVoice::capture(&paths.voices_dir, "A")?;
                fs::write(&changed, b"first").unwrap();
                File::options().write(true).open(&changed).unwrap().set_modified(stamp).unwrap();
                let take = sp::Take {
                    n, engine: snapshot.unwrap().tag(), voice: "A".into(),
                    origin: Some(TakeOrigin::Partial), ..Default::default()
                };
                Ok((vec![0.2; 4800], serde_json::Value::Null, take, Some(captured.recording_revision().to_owned())))
            });
        assert_eq!(restored.unwrap_err(), t!("speech-fragment-edited"));
        assert!(crate::speech::load(&p.workspace, &pid).unwrap().chapters[0].blocks[0].takes.is_empty());
        let mut transcribed = Vec::new();
        let response = compare_with(&p, &pid, &id, &sides, &|_| {
            RENDER.set(Some(Box::new(|snapshot, n| {
                assert_eq!(snapshot.tag(), "higgs:q8_0");
                Ok((vec![0.2; 4800], serde_json::Value::Null, sp::Take {
                    n, engine: snapshot.tag(), voice: ["A", "B"][n as usize - 1].into(),
                    text: "Hello.".into(), origin: Some(TakeOrigin::Partial), ..Default::default()
                }))
            })));
        }, |voice, _| {
            transcribed.push(voice.to_owned());
            voices::write_transcript(&p.voices_dir, voice, "Transcript")
        }, super::super::synth_local_captured).unwrap();
        assert_eq!(transcribed, ["A", "B"]);
        let expected = keys();
        assert_ne!(expected[0], expected[1]);
        assert!(expected.iter().zip(without_text).all(|(new, old)| new != &old));
        assert_eq!(response["takes"], json!([1, 2]));
        let saved = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_eq!(saved.settings, before.settings);
        let block = &saved.chapters[0].blocks[0];
        assert_eq!(block.voice, before.chapters[0].blocks[0].voice);
        assert_eq!(block.active, None);
        for (take, key) in block.takes.iter().zip(expected) {
            assert_eq!(take.key, key);
            assert_eq!(take.engine, "higgs:q8_0");
        }
        let mut sides = sides;
        sides[0].take = 1;
        sides[1].take = 2;
        let mut chosen = saved.clone();
        let b = chosen.block_mut(&id).unwrap();
        b.engine = Some(sides[1].engine.clone());
        b.voice = sides[1].voice.clone();
        b.active = Some(2);
        b.ab.push(sp::AbVote { sides: sides.to_vec(), picked: Some(1) });
        let put = |mut body: serde_json::Value| {
            body["chapters"][0]["blocks"][0]["takes"][1]["comparison"] = json!({"selected": true});
            let parsed = api::parse_put(body).unwrap();
            assert!(parsed.chapters[0].blocks[0].takes[1].comparison.is_none());
            crate::speech::storage::try_edit(&p.workspace, &pid, |was| api::apply_put(&p, parsed, was)).unwrap();
            crate::speech::load(&p.workspace, &pid).unwrap()
        };
        let check = |project: &sp::SpeechProject, expected: &str| {
            let block = &project.chapters[0].blocks[0];
            let key = block_key(&p, project, block).unwrap();
            assert_eq!(sp::status_for(project, block, &key), expected);
            assert_eq!(super::super::export_check(&p, &pid, project).is_empty(), expected == "ready");
            assert!(!sp::active_approved(block));
        };
        let mut tie = chosen.clone();
        tie.block_mut(&id).unwrap().ab[0].picked = None;
        check(&put(json!(tie)), "stale");
        let mut forged = chosen.clone();
        forged.block_mut(&id).unwrap().ab[0].sides[0].voice = None;
        check(&put(json!(forged)), "stale");
        let winner = put(json!(chosen));
        check(&winner, "ready");
        let mut imported = winner.clone();
        let pinned = imported.block_mut(&id).unwrap();
        pinned.pinned = pinned.active;
        pinned.own_ref = Some(sp::OwnRef { file: "uploaded.wav".into(), whole: true, ..Default::default() });
        let pinned = &imported.chapters[0].blocks[0];
        assert!(!sp::comparison_replaces_reference(&imported, pinned));
        assert_eq!(imported.engine_of(pinned), supertonic::ENGINE);
        assert_eq!(imported.voice_of(pinned).as_deref(), Some("F1"));
        assert_eq!(block_key(&p, &imported, pinned).unwrap(),
            super::super::key_for_text(&p, &imported, pinned, &pinned.text));
        assert_eq!(winner.settings, before.settings);
        assert_eq!(winner.chapters[0].blocks[0].takes[1].key, block.takes[1].key);
        for edit in ["text", "voice", "engine", "active", "render_params"] {
            let mut changed = winner.clone();
            let b = changed.block_mut(&id).unwrap();
            match edit {
                "text" => b.text = "Different.".into(),
                "voice" => b.voice = Some("A".into()),
                "engine" => b.engine = None,
                "active" => b.active = Some(1),
                _ => changed.settings.params.temperature += 0.01,
            }
            check(&put(json!(changed)), "stale");
        }
        let restored = put(json!(winner));
        check(&restored, "ready");
        let b = &restored.chapters[0].blocks[0];
        assert_eq!(restored.engine_of(b), "higgs");
        assert_eq!(restored.voice_of(b).as_deref(), Some("B"));
        let ordinary = b.clone().for_render();
        assert_eq!(restored.engine_of(&ordinary), supertonic::ENGINE);
        assert_eq!(restored.voice_of(&ordinary).as_deref(), Some("F1"));
        assert_eq!(block_key(&p, &restored, &ordinary).unwrap(),
            super::super::key_for_text(&p, &restored, b, &b.text));
        let key = block_key(&p, &restored, b).unwrap();
        let tag = crate::speech::preparation::VoiceTag::read(&p.voices_dir, Some("B")).current;
        let editor_key = |book: &sp::SpeechProject, block: &sp::Block| {
            sp::synth_key(book, block, "preset:F1", supertonic::ENGINE, 12.0, "")
        };
        assert_eq!(restored.editor_engine(b), supertonic::ENGINE);
        assert_eq!(restored.editor_voice(b).as_deref(), Some("F1"));
        let original = editor_key(&before, &before.chapters[0].blocks[0]);
        assert_eq!(editor_key(&restored, b), original);
        assert_eq!(editor_key(&restored, &ordinary), original);
        let mut side_view = restored.clone();
        side_view.settings.engine = "higgs".into();
        side_view.settings.voice = Some("B".into());
        let public = |label: &str| sp::synth_key(&side_view, b, label, "higgs:q8_0", 12.0, "");
        assert_ne!(public(&tag), public(&format!("{tag}x")));
        assert_eq!(public(&tag), sp::indexed_key(&restored, b,
            &super::super::preparation::VoiceTag::read(&p.voices_dir, Some("B")).current,
            "higgs:q8_0", 12.0, "", None));
        assert_eq!(judged_takes(b, &[1, 2], &key).map(|t| t.n).collect::<Vec<_>>(), [2]);
        assert!(super::super::fragment_on_same_take(b, &key, &b.text, &b.takes[1]));
        let audio = p.voices_dir.join("B.wav");
        let stamp = fs::metadata(&audio).unwrap().modified().unwrap();
        for (bytes, state) in [(b"ringer", "stale"), (b"second", "ready")] {
            fs::write(&audio, bytes).unwrap();
            File::options().write(true).open(&audio).unwrap().set_modified(stamp).unwrap();
            check(&restored, state);
            assert_eq!(super::super::keys_cached(&p, &restored)[&id] == key, state == "ready");
            let live = super::super::preparation::VoiceTag::read(&p.voices_dir, Some("B")).current;
            let (label, revision) = sp::voice_evidence(&live, "higgs", "B");
            assert_eq!(label == tag, state == "ready");
            assert_eq!(label, crate::speech::preparation::VoiceTag::read(&p.voices_dir, Some("B")).current);
            assert_eq!(revision.unwrap().unwrap(), voices::audio_revision(&audio).unwrap());
            assert_eq!(editor_key(&restored, b), original);
            let direct = if state == "ready" {
                public(label)
            } else {
                public(&format!("{}|{label}", voices::audio_revision(&audio).unwrap()))
            };
            assert_eq!(direct, sp::indexed_key(&restored, b, &live, "higgs:q8_0", 12.0, "", None));
            assert_eq!(direct == public(&tag), state == "ready");
        }
        voices::write_transcript(&p.voices_dir, "B", "Changed").unwrap();
        check(&restored, "stale");
        voices::write_transcript(&p.voices_dir, "B", "Transcript").unwrap();
        check(&restored, "ready");
        let mut ordinary = restored.clone();
        ordinary.settings.engine = "higgs".into();
        ordinary.settings.voice = Some("B".into());
        ordinary.chapters[0].blocks[0].ab[0].picked = None;
        let tied = sp::new_id();
        crate::speech::save(&p.workspace, &tied, &ordinary).unwrap();
        ordinary.chapters[0].blocks[0].ab.clear();
        let unvoted = sp::new_id();
        crate::speech::save(&p.workspace, &unvoted, &ordinary).unwrap();
        let corrected_id = sp::new_id();
        let mut corrected = restored.clone();
        let mut probe = b.clone();
        probe.text = "Corrected.".into();
        let mut voiced = sp::Take { comparison: sp::voted_comparison(&restored, b).cloned(), ..Default::default() };
        let corrected_key = super::super::KeyBatch::new(&p, &restored).unwrap()
            .fragment_key(&probe, voiced.comparison.as_mut()).unwrap();
        super::super::add_take(&mut probe, &b.takes[1], "corrected.flac".into(), 1, 0.2,
            corrected_key, "Corrected.".into(), &voiced, false).unwrap();
        probe.active = Some(3);
        corrected.chapters[0].blocks[0] = probe;
        crate::speech::save(&p.workspace, &corrected_id, &corrected).unwrap();
        rename_voice(&p, "B", "Reader", || voices::rename(&p.voices_dir, "B", "Reader")).unwrap();
        for after_put in [false, true] {
            let book = crate::speech::load(&p.workspace, &corrected_id).unwrap();
            let block = &book.chapters[0].blocks[0];
            assert_eq!(book.voice_of(block).as_deref(), Some("Reader"));
            assert_eq!(block.takes[2].key, block_key(&p, &book, block).unwrap());
            if !after_put {
                let parsed = api::parse_put(json!(book)).unwrap();
                crate::speech::storage::try_edit(&p.workspace, &corrected_id, |was| api::apply_put(&p, parsed, was)).unwrap();
            }
        }
        for other in [tied, unvoted] {
            let book = crate::speech::load(&p.workspace, &other).unwrap();
            let b = &book.chapters[0].blocks[0];
            assert!(sp::voted_comparison(&book, b).is_none());
            assert_eq!(book.voice_of(b).as_deref(), Some("Reader"));
            assert_eq!(b.takes[1].key, block_key(&p, &book, b).unwrap());
        }
        let renamed = crate::speech::load(&p.workspace, &pid).unwrap();
        check(&renamed, "ready");
        let selected = &renamed.chapters[0].blocks[0];
        assert!(!selected.takes[1].key.starts_with("ab:"));
        let (file, _) = crate::speech::package::pack(&p, &pid, true).unwrap();
        let bytes = fs::read(p.workspace.join(&pid).join("exports").join(file)).unwrap();
        for collision in [false, true] {
            let dest = tempfile::tempdir().unwrap();
            let (mut target, _) = cloud_order_tests::fixture(dest.path());
            target.models_root.clone_from(&p.models_root);
            fs::create_dir_all(&target.voices_dir).unwrap();
            if collision {
                fs::write(target.voices_dir.join("Reader.wav"), b"local").unwrap();
            }
            let (copy, _) = crate::speech::package::unpack(&target, &bytes).unwrap();
            let imported = crate::speech::load(&target.workspace, &copy).unwrap();
            let b = &imported.chapters[0].blocks[0];
            let name = if collision { "Reader 2" } else { "Reader" };
            assert_eq!(imported.engine_of(b), "higgs");
            assert_eq!(imported.voice_of(b).as_deref(), Some(name));
            let status = || sp::status_for(&imported, b, &block_key(&target, &imported, b).unwrap());
            assert_eq!(status(), "ready");
            let path = target.voices_dir.join(format!("{name}.wav"));
            let stamp = fs::metadata(&path).unwrap().modified().unwrap();
            fs::write(&path, b"ringer").unwrap();
            File::options().write(true).open(&path).unwrap().set_modified(stamp).unwrap();
            assert_eq!(status(), "stale");
        }
        let renamed = put(json!(renamed));
        check(&renamed, "ready");
        let b = &renamed.chapters[0].blocks[0];
        assert_eq!(renamed.voice_of(b).as_deref(), Some("Reader"));
        assert_eq!(b.ab[0].sides[1].voice.as_deref(), Some("Reader"));
        assert_eq!(b.takes[1].origin, Some(TakeOrigin::Partial));
        fs::write(p.voices_dir.join("Reader.wav"), b"different recording").unwrap();
        check(&renamed, "stale");

        let audio = p.voices_dir.join("Reader.wav");
        fs::write(&audio, b"second").unwrap();
        File::options().write(true).open(&audio).unwrap().set_modified(stamp).unwrap();
        check(&renamed, "ready");
        let mut scoped = renamed.clone();
        scoped.dictionary.push(crate::text::pron_dict::Entry {
            id: "new-name".into(), voice: "Next".into(), find: "Hello".into(), say: "Goodbye".into(),
            ..Default::default()
        });
        crate::speech::save(&p.workspace, &pid, &scoped).unwrap();
        rename_voice(&p, "Reader", "Next", || voices::rename(&p.voices_dir, "Reader", "Next")).unwrap();
        let changed = crate::speech::load(&p.workspace, &pid).unwrap();
        check(&changed, "stale");
        check(&put(json!(changed)), "stale");
    }

    #[test]
    fn renaming_an_inherited_library_voice_preserves_the_other_engines_preset() {
        for library_default in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (paths, _) = cloud_order_tests::fixture(root.path());
            fs::create_dir_all(&paths.voices_dir).unwrap();
            fs::write(paths.voices_dir.join("F2.wav"), b"recording").unwrap();
            let mut book = sp::from_lines("Book", "Default.\nOverride.\nLanguage.\nCast.", "N");
            book.settings.engine = if library_default { "higgs" } else { supertonic::ENGINE }.into();
            book.settings.one_voice = false;
            book.settings.voice = Some("F2".into());
            book.settings.lang = "en".into();
            book.settings.lang_voices.insert("ru".into(), "F2".into());
            book.cast.insert("Ann".into(), "F2".into());
            let blocks = &mut book.chapters[0].blocks;
            blocks[2].lang = "ru".into();
            blocks[3].speaker = "Ann".into();
            for b in &mut blocks[1..] {
                b.engine = Some(if library_default { supertonic::ENGINE } else { "higgs" }.into());
            }
            for index in 0..4 {
                let b = &book.chapters[0].blocks[index];
                assert_eq!(book.voice_of(b).as_deref(), Some("F2"));
                let take = sp::Take {
                    n: 1, file: format!("{index}.flac"), text: b.text.clone(), voice: "F2".into(),
                    engine: book.engine_of(b).into(), key: block_key(&paths, &book, b).unwrap(),
                    ..Default::default()
                };
                let b = &mut book.chapters[0].blocks[index];
                b.active = Some(1);
                b.takes.push(take);
            }
            let pid = sp::new_id();
            crate::speech::save(&paths.workspace, &pid, &book).unwrap();
            let mut hidden = book.clone();
            hidden.settings.one_voice = true;
            assert!(hidden.rename_voice("F2", "Reader"));
            hidden.settings.one_voice = false;
            super::super::rename_voice(&paths, "F2", "Reader", || voices::rename(&paths.voices_dir, "F2", "Reader")).unwrap();
            let renamed = crate::speech::load(&paths.workspace, &pid).unwrap();
            for (index, b) in renamed.blocks().enumerate() {
                let name = if renamed.engine_of(b) == "higgs" { "Reader" } else { "F2" };
                assert_eq!(renamed.voice_of(b).as_deref(), Some(name));
                assert_eq!(hidden.voice_of(&hidden.chapters[0].blocks[index]).as_deref(), Some(name));
                assert_eq!(b.voice.as_deref(), (index != 0).then_some(name));
                assert_eq!(b.takes[0].voice, name);
                assert_eq!(b.takes[0].key, block_key(&paths, &renamed, b).unwrap());
            }
        }
    }

    #[test]
    fn inactive_implicit_preset_keeps_its_voice_when_the_library_default_is_renamed() {
        let root = tempfile::tempdir().unwrap();
        let (p, _) = cloud_order_tests::fixture(root.path());
        let mut project = sp::from_text("Book", "Hello.", "N");
        project.settings.engine = "higgs".into();
        project.settings.one_voice = false;
        project.settings.voice = Some("F2".into());
        project.settings.auto_stress = false;
        let mut sides = Vec::new();
        for (index, voice) in [None, Some("F1")].into_iter().enumerate() {
            let side = sp::AbSide {
                take: index as u32 + 1, engine: supertonic::ENGINE.into(), voice: voice.map(str::to_owned), model_profile: None,
            };
            let b = &project.chapters[0].blocks[0];
            let mut render = b.clone().for_render();
            render.engine = Some(side.engine.clone());
            render.voice.clone_from(&side.voice);
            let mut take = sp::Take {
                n: side.take, source: "ab".into(), engine: side.engine.clone(),
                text: b.text.clone(), voice: project.voice_of(&render).unwrap(),
                key: block_key(&p, &project, &render).unwrap(), ..Default::default()
            };
            take.comparison = Some(sp::Comparison::rendered("pair", index, &side, &project, b, &take, None));
            project.chapters[0].blocks[0].takes.push(take);
            sides.push(side);
        }
        assert!(project.rename_voice("F2", "Reader"));
        assert!(project.rename_voice("Reader", "Narrator"));
        let b = &mut project.chapters[0].blocks[0];
        b.active = Some(1);
        b.engine = Some(supertonic::ENGINE.into());
        b.ab.push(sp::AbVote { sides, picked: Some(0) });
        let saved: sp::SpeechProject = serde_json::from_value(json!(project)).unwrap();
        let b = &saved.chapters[0].blocks[0];
        assert_eq!(saved.voice_of(b).as_deref(), Some("F2"));
        assert_eq!(saved.voice_of(&b.clone().for_render()).as_deref(), Some("Narrator"));
        assert_eq!(b.takes[0].key, block_key(&p, &saved, b).unwrap());
    }

    #[test]
    fn publishing_a_blind_side_does_not_rekey_an_ordinary_take() {
        let root = tempfile::tempdir().unwrap();
        let (p, _) = cloud_order_tests::fixture(root.path());
        let mut project = sp::from_text("Book", "Hello.", "N");
        project.settings.engine = "higgs".into();
        project.settings.one_voice = false;
        project.settings.voice = Some("Reader".into());
        project.settings.auto_stress = false;
        fs::create_dir_all(&p.voices_dir).unwrap();
        let wav = p.voices_dir.join("Reader.wav");
        fs::write(&wav, b"original").unwrap();
        let stamp = fs::metadata(&wav).unwrap().modified().unwrap();
        let b = &project.chapters[0].blocks[0];
        let key = block_key(&p, &project, b).unwrap();
        let b = &mut project.chapters[0].blocks[0];
        b.active = Some(1);
        b.takes.push(sp::Take {
            n: 1, source: "synth".into(), engine: "higgs".into(), voice: "Reader".into(),
            key: key.clone(), text: b.text.clone(), ..Default::default()
        });
        fs::write(&wav, b"impostor").unwrap();
        File::options().write(true).open(&wav).unwrap().set_modified(stamp).unwrap();
        let side = sp::AbSide { take: 2, engine: "higgs".into(), voice: Some("Reader".into()), model_profile: None };
        let mut take = sp::Take {
            n: 2, source: "ab".into(), engine: side.engine.clone(), voice: "Reader".into(), ..Default::default()
        };
        let b = &project.chapters[0].blocks[0];
        let revision = voices::audio_revision(&wav).unwrap();
        take.key = block_key(&p, &project, &b.clone().for_render()).unwrap();
        assert_ne!(take.key, key);
        let side_key = take.key.clone();
        take.comparison = Some(sp::Comparison::rendered("pair", 0, &side, &project, b, &take,
            Some(("Reader".into(), "inputs".into(), revision.clone()))));
        project.chapters[0].blocks[0].takes.push(take);
        fs::write(&wav, b"original").unwrap();
        File::options().write(true).open(&wav).unwrap().set_modified(stamp).unwrap();
        let b = &project.chapters[0].blocks[0];
        assert_eq!(block_key(&p, &project, b).unwrap(), key);
        assert_eq!(super::super::keys_cached(&p, &project)[&b.id], key);
        assert_eq!(sp::status_for(&project, b, &key), "ready");

        let other = sp::AbSide { take: 3, engine: supertonic::ENGINE.into(), voice: Some("F1".into()), model_profile: None };
        let mut alternate = sp::Take {
            n: 3, source: "ab".into(), engine: other.engine.clone(), voice: "F1".into(), ..Default::default()
        };
        alternate.comparison = Some(sp::Comparison::rendered("pair", 1, &other, &project, b, &alternate, None));
        let b = &mut project.chapters[0].blocks[0];
        b.takes.push(alternate);
        b.engine = Some(side.engine.clone());
        b.voice.clone_from(&side.voice);
        b.ab.push(sp::AbVote { sides: vec![side, other], picked: Some(0) });
        b.active = Some(2);
        fs::write(&wav, b"impostor").unwrap();
        File::options().write(true).open(&wav).unwrap().set_modified(stamp).unwrap();
        let b = &project.chapters[0].blocks[0];
        assert!(sp::voted_comparison(&project, b).is_some());
        assert_eq!(block_key(&p, &project, b).unwrap(), side_key);
        fs::write(&wav, b"original").unwrap();
        File::options().write(true).open(&wav).unwrap().set_modified(stamp).unwrap();
        let original = voices::audio_revision(&wav).unwrap();
        assert_ne!(original, revision);
        let label = crate::speech::preparation::VoiceTag::read(&p.voices_dir, Some("Reader")).current;
        let initial = sp::synth_key(&project, &project.chapters[0].blocks[0], &label, "higgs:q8_0", 12.0, "");
        for active in [2, 1, 2, 1] {
            project.chapters[0].blocks[0].active = Some(active);
            let b = &project.chapters[0].blocks[0];
            assert_eq!(b.ab[0].picked, Some(0));
            assert_eq!(sp::synth_key(&project, b, &label, "higgs:q8_0", 12.0, ""), initial);
            let current = block_key(&p, &project, b).unwrap();
            assert_eq!(super::super::keys_cached(&p, &project)[&b.id], current);
            assert_eq!(current == key, active == 1);
            assert_eq!(sp::status_for(&project, b, &current), if active == 1 { "ready" } else { "stale" });
            let render = b.clone().for_render();
            assert_eq!(block_key(&p, &project, &render).unwrap(), current);
            assert_eq!(sp::retake_recording(&project, &render, original.clone()), (active == 2).then(|| original.clone()));
        }
    }

    #[test]
    fn a_rename_preserves_both_ordinary_renders_of_the_same_recording_across_a_vote() {
        use super::super::{rename_voice, render_snapshot_tests::RENDER, scoped_ab_takes, voice_block};
        for selected in [1, 4] {
            let root = tempfile::tempdir().unwrap();
            let (p, _) = cloud_order_tests::fixture(root.path());
            let model = p.models_root.join("higgs-q8_0");
            fs::create_dir_all(&model).unwrap();
            fs::write(model.join("q8_0.gguf"), b"marker").unwrap();
            fs::write(p.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
            fs::create_dir_all(&p.voices_dir).unwrap();
            let wav = p.voices_dir.join("Reader.wav");
            fs::write(&wav, b"voice B").unwrap();
            let stamp = fs::metadata(&wav).unwrap().modified().unwrap();
            let replace = |path: &Path, bytes: &[u8]| {
                fs::write(path, bytes).unwrap();
                File::options().write(true).open(path).unwrap().set_modified(stamp).unwrap();
            };
            voices::write_transcript(&p.voices_dir, "Reader", "Transcript").unwrap();
            let mut book = sp::from_text("Book", "Hello.", "N");
            book.settings.engine = "higgs".into();
            book.settings.voice = Some("Reader".into());
            book.settings.one_voice = false;
            book.settings.auto_stress = false;
            let pid = sp::new_id();
            let id = book.chapters[0].blocks[0].id.clone();
            crate::speech::save(&p.workspace, &pid, &book).unwrap();
            let render = || RENDER.set(Some(Box::new(|snapshot, n| {
                Ok((vec![0.2; 4800], serde_json::Value::Null, sp::Take {
                    n, engine: snapshot.tag(), voice: "Reader".into(), duration: 0.2,
                    text: "Hello.".into(), origin: Some(TakeOrigin::Partial), ..Default::default()
                }))
            })));
            render();
            assert_eq!(voice_block(&p, &pid, &id, 1, "synth", &|_| {}).unwrap(), [1]);
            replace(&wav, b"voice A");
            let sides = [2, 3].map(|take| sp::AbSide {
                engine: "higgs".into(), voice: Some("Reader".into()), take, model_profile: None,
            });
            scoped_ab_takes(&p, &pid, &id, &sides, &|_| render()).unwrap();
            crate::speech::storage::try_edit(&p.workspace, &pid, |book| {
                let block = book.block_mut(&id).unwrap();
                block.engine = Some("higgs".into());
                block.voice = Some("Reader".into());
                block.ab.push(sp::AbVote { sides: sides.to_vec(), picked: Some(0) });
                block.active = Some(2);
                Ok(())
            }).unwrap();
            replace(&wav, b"voice B");
            render();
            assert_eq!(voice_block(&p, &pid, &id, 1, "synth", &|_| {}).unwrap(), [4]);
            let mut book = crate::speech::load(&p.workspace, &pid).unwrap();
            let b = book.block_mut(&id).unwrap();
            assert_ne!(b.takes[0].key, b.takes[3].key);
            assert_eq!(b.takes[0].metadata_recording, b.takes[3].key_recording);
            b.active = Some(selected);
            crate::speech::save(&p.workspace, &pid, &book).unwrap();
            rename_voice(&p, "Reader", "Narrator", || voices::rename(&p.voices_dir, "Reader", "Narrator")).unwrap();
            let choose = |number, ready| {
                let mut book = crate::speech::load(&p.workspace, &pid).unwrap();
                book.block_mut(&id).unwrap().active = Some(number);
                let mut body = json!(book);
                body["chapters"][0]["blocks"][0]["takes"][0]["recording_rename"] = json!("forged");
                let parsed = api::parse_put(body).unwrap();
                crate::speech::storage::try_edit(&p.workspace, &pid, |was| api::apply_put(&p, parsed, was)).unwrap();
                let book = crate::speech::load(&p.workspace, &pid).unwrap();
                let block = &book.chapters[0].blocks[0];
                let key = block_key(&p, &book, block).unwrap();
                assert_eq!(sp::status_for(&book, block, &key), if ready { "ready" } else { "stale" });
                assert_eq!(block.takes[number as usize - 1].origin, Some(TakeOrigin::Partial));
            };
            let renamed = p.voices_dir.join("Narrator.wav");
            replace(&renamed, b"voice C");
            choose(5 - selected, false);
            replace(&renamed, b"voice B");
            choose(5 - selected, true);
            choose(selected, true);
            choose(2, false);
        }
    }

    #[test]
    fn an_unselected_side_can_follow_a_rename_only_with_the_same_render_inputs() {
        use super::super::{export_check, rename_voice, render_snapshot_tests::RENDER, scoped_ab_takes};
        for single in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let (p, _) = cloud_order_tests::fixture(root.path());
            let model = p.models_root.join("higgs-q8_0");
            fs::create_dir_all(&model).unwrap();
            fs::write(model.join("q8_0.gguf"), b"marker").unwrap();
            fs::write(p.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
            fs::create_dir_all(&p.voices_dir).unwrap();
            let mut project = sp::from_text("Book", "Hello.", "N");
            project.settings.engine = supertonic::ENGINE.into();
            project.settings.voice = Some("F1".into());
            project.settings.one_voice = single;
            project.settings.auto_stress = false;
            let id = project.chapters[0].blocks[0].id.clone();
            let pid = sp::new_id();
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            let mut sides = ["A", "B"].map(|name| {
                fs::write(p.voices_dir.join(format!("{name}.wav")), b"original").unwrap();
                voices::write_transcript(&p.voices_dir, name, "Transcript").unwrap();
                sp::AbSide { engine: "higgs".into(), voice: Some(name.into()), ..Default::default() }
            });
            scoped_ab_takes(&p, &pid, &id, &sides, &|_| {
                RENDER.set(Some(Box::new(|snapshot, n| {
                    Ok((vec![0.2; 4800], serde_json::Value::Null, sp::Take {
                        n, engine: snapshot.tag(), voice: ["A", "B"][n as usize - 1].into(),
                        origin: Some(TakeOrigin::Partial), text: "Hello.".into(), ..Default::default()
                    }))
                })));
            }).unwrap();
            let inactive_id = sp::new_id();
            if !single {
                let mut inactive = crate::speech::load(&p.workspace, &pid).unwrap();
                inactive.settings.engine = "higgs".into();
                inactive.settings.voice = Some("B".into());
                inactive.dictionary.push(crate::text::pron_dict::Entry {
                    id: "name".into(), voice: "Reader".into(), find: "Hello".into(), say: "Goodbye".into(),
                    ..Default::default()
                });
                let block = &inactive.chapters[0].blocks[0];
                assert_eq!(block_key(&p, &inactive, block).unwrap(), block.takes[1].key);
                crate::speech::save(&p.workspace, &inactive_id, &inactive).unwrap();
            }
            rename_voice(&p, "B", "Reader", || voices::rename(&p.voices_dir, "B", "Reader")).unwrap();
            let mut vote = crate::speech::load(&p.workspace, &pid).unwrap();
            let b = vote.block_mut(&id).unwrap();
            assert_eq!(b.active, None);
            let old = b.takes[1].clone();
            sides[0].take = 1;
            sides[1].take = 2;
            sides[1].voice = Some("Reader".into());
            b.engine = Some(sides[1].engine.clone());
            b.voice = sides[1].voice.clone();
            b.active = Some(2);
            b.ab.push(sp::AbVote { sides: sides.to_vec(), picked: Some(1) });
            if !single {
                let mut inactive = crate::speech::load(&p.workspace, &inactive_id).unwrap();
                let candidate = inactive.block_mut(&id).unwrap();
                candidate.voice.clone_from(&b.voice);
                candidate.engine.clone_from(&b.engine);
                candidate.ab.clone_from(&b.ab);
                candidate.active = b.active;
                let parsed = api::parse_put(json!(inactive)).unwrap();
                crate::speech::storage::try_edit(&p.workspace, &inactive_id, |was| api::apply_put(&p, parsed, was)).unwrap();
                let saved = crate::speech::load(&p.workspace, &inactive_id).unwrap();
                let block = &saved.chapters[0].blocks[0];
                assert_eq!(sp::status_for(&saved, block, &block_key(&p, &saved, block).unwrap()), "stale");
                assert_eq!(block.takes[1].key, old.key);
            }
            let put = |body: &sp::SpeechProject, ready: bool| {
                let mut input = json!(body);
                input["chapters"][0]["blocks"][0]["takes"][1]["comparison"] = json!({"library": null});
                let parsed = api::parse_put(input).unwrap();
                crate::speech::storage::try_edit(&p.workspace, &pid, |was| api::apply_put(&p, parsed, was)).unwrap();
                let saved = crate::speech::load(&p.workspace, &pid).unwrap();
                let b = &saved.chapters[0].blocks[0];
                let key = block_key(&p, &saved, b).unwrap();
                assert_eq!(b.takes[1].key == key, ready);
                assert_eq!(b.takes[1].key != old.key, ready);
                assert_eq!(b.takes[1].origin, old.origin);
                assert_eq!(export_check(&p, &pid, &saved).is_empty(), ready);
            };
            let audio = p.voices_dir.join("Reader.wav");
            let stamp = fs::metadata(&audio).unwrap().modified().unwrap();
            let replace = |bytes: &[u8]| {
                fs::write(&audio, bytes).unwrap();
                File::options().write(true).open(&audio).unwrap().set_modified(stamp).unwrap();
            };
            replace(b"impostor");
            put(&vote, false);
            replace(b"original");
            voices::write_transcript(&p.voices_dir, "Reader", "Different").unwrap();
            put(&vote, false);
            voices::write_transcript(&p.voices_dir, "Reader", "Transcript").unwrap();
            let mut edited = vote.clone();
            edited.block_mut(&id).unwrap().text = "Changed.".into();
            put(&edited, false);
            let mut malformed = vote.clone();
            malformed.chapters[0].blocks.insert(0, sp::Block { id: id.clone(), text: "Duplicate.".into(), ..Default::default() });
            let parsed = api::parse_put(json!(malformed)).unwrap();
            let error = crate::speech::storage::try_edit(&p.workspace, &pid, |was| api::apply_put(&p, parsed, was)).unwrap_err();
            assert!(error.contains("empty or repeated"), "{error}");
            put(&vote, true);
            put(&vote, true);
            if !single {
                replace(b"impostor");
                let winner = crate::speech::load(&p.workspace, &pid).unwrap();
                let block = &winner.chapters[0].blocks[0];
                let replacement = block_key(&p, &winner, block).unwrap();
                assert_eq!(sp::status_for(&winner, block, &replacement), "stale");
                let render = || RENDER.set(Some(Box::new(|snapshot, n| {
                    Ok((vec![0.2; 4800], serde_json::Value::Null, sp::Take {
                        n, engine: snapshot.tag(), voice: "Reader".into(), duration: 0.2,
                        text: "Hello.".into(), ..Default::default()
                    }))
                })));
                render();
                let done = std::cell::Cell::new(0);
                let made = super::super::voice_block(&p, &pid, &id, 2, "multitake", &|_| {
                    if done.replace(1) == 0 {
                        render();
                    }
                }).unwrap();
                assert_eq!(made, [3, 4]);
                let retaken = crate::speech::load(&p.workspace, &pid).unwrap();
                let block = &retaken.chapters[0].blocks[0];
                assert_eq!(block.active, Some(4));
                assert!(block.takes[2..].iter().all(|t| t.key == replacement && t.comparison.is_none()));
                let label = crate::speech::preparation::VoiceTag::read(&p.voices_dir, Some("Reader")).current;
                let mut fresh = block.clone();
                fresh.active = None;
                fresh.takes.clear();
                fresh.ab.clear();
                assert_eq!(sp::synth_key(&retaken, block, &label, "higgs:q8_0", 12.0, ""),
                    sp::synth_key(&retaken, &fresh, &label, "higgs:q8_0", 12.0, ""));
                assert_eq!(block_key(&p, &retaken, block).unwrap(), replacement);
                assert_eq!(super::super::keys_cached(&p, &retaken)[&id], replacement);
                assert!(export_check(&p, &pid, &retaken).is_empty());
                assert_eq!(replacement.len(), 20);
                let (file, _) = crate::speech::package::pack(&p, &pid, true).unwrap();
                let bytes = fs::read(p.workspace.join(&pid).join("exports").join(file)).unwrap();
                let dest = tempfile::tempdir().unwrap();
                let (mut target, _) = cloud_order_tests::fixture(dest.path());
                target.models_root.clone_from(&p.models_root);
                fs::create_dir_all(&target.voices_dir).unwrap();
                let (copy, _) = crate::speech::package::unpack(&target, &bytes).unwrap();
                let imported = crate::speech::load(&target.workspace, &copy).unwrap();
                let imported_block = &imported.chapters[0].blocks[0];
                let status = || sp::status_for(&imported, imported_block, &block_key(&target, &imported, imported_block).unwrap());
                assert_eq!(status(), "ready");
                let path = target.voices_dir.join("Reader.wav");
                let time = fs::metadata(&path).unwrap().modified().unwrap();
                fs::write(&path, b"original").unwrap();
                File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
                assert_eq!(status(), "stale");
                replace(b"original");
                assert_ne!(super::super::keys_cached(&p, &retaken)[&id], replacement);
                assert!(!export_check(&p, &pid, &retaken).is_empty());
                let next = scoped_ab_takes(&p, &pid, &id, &sides, &|_| {
                    RENDER.set(Some(Box::new(|snapshot, n| {
                        Ok((vec![0.2; 4800], serde_json::Value::Null, sp::Take {
                            n, engine: snapshot.tag(), voice: ["A", "Reader"][n as usize - 5].into(),
                            text: "Hello.".into(), ..Default::default()
                        }))
                    })));
                }).unwrap();
                assert_eq!(next["takes"], json!([5, 6]));
                replace(b"impostor");
                let again = scoped_ab_takes(&p, &pid, &id, &sides, &|_| {
                    RENDER.set(Some(Box::new(|snapshot, n| {
                        Ok((vec![0.2; 4800], serde_json::Value::Null, sp::Take {
                            n, engine: snapshot.tag(), voice: ["A", "Reader"][n as usize - 7].into(),
                            text: "Hello.".into(), ..Default::default()
                        }))
                    })));
                }).unwrap();
                assert_eq!(again["takes"], json!([7, 8]));
                let mut book = crate::speech::load(&p.workspace, &pid).unwrap();
                let b = &mut book.chapters[0].blocks[0];
                assert_eq!(b.takes[7].key, replacement);
                assert_eq!(b.takes[7].key_recording, b.takes[3].key_recording);
                assert_eq!(super::super::judged_takes(b, &[3, 4, 8], &replacement).count(), 3);
                let mut second_pair = sides.to_vec();
                second_pair[0].take = 7;
                second_pair[1].take = 8;
                b.ab.push(sp::AbVote { sides: second_pair, picked: Some(1) });
                for active in [None, Some(3), Some(4), Some(8)] {
                    book.chapters[0].blocks[0].active = active;
                    assert_eq!(block_key(&p, &book, &book.chapters[0].blocks[0]).unwrap(), replacement);
                }
            }
        }
    }

    #[test]
    fn voted_recording_and_continuation_sides_survive_put_without_changing_the_source() {
        use super::super::{export_check, render_snapshot_tests::RENDER, scoped_ab_takes, takes_dir};
        let root = tempfile::tempdir().unwrap();
        let (p, _) = cloud_order_tests::fixture(root.path());
        let model = p.models_root.join("higgs-q8_0");
        fs::create_dir_all(&model).unwrap();
        fs::write(model.join("q8_0.gguf"), b"marker").unwrap();
        fs::write(p.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
        fs::create_dir_all(&p.voices_dir).unwrap();
        fs::write(p.voices_dir.join("Reader.wav"), b"reader").unwrap();
        voices::write_transcript(&p.voices_dir, "Reader", "Transcript").unwrap();
        for (single, own) in [(true, true), (false, true), (true, false), (false, false)] {
            let pid = sp::new_id();
            let mut project = sp::from_lines("Book", "First.\nNext.", "N");
            project.settings.one_voice = single;
            project.settings.auto_stress = false;
            project.settings.continuation = true;
            project.settings.engine = "higgs".into();
            project.settings.voice = Some("Reader".into());
            let first = &mut project.chapters[0].blocks[0];
            first.active = Some(1);
            first.approved_take = Some(1);
            first.review = "approved".into();
            first.takes.push(sp::Take { n: 1, file: "first.flac".into(), duration: 1.0, ..Default::default() });
            let dir = takes_dir(&p, &pid);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("first.flac"), b"source").unwrap();
            let b = &mut project.chapters[0].blocks[1];
            b.own_ref = own.then(|| sp::OwnRef { file: "own.wav".into(), whole: true, ..Default::default() });
            if own {
                let refs = p.workspace.join(&pid).join("refs");
                fs::create_dir_all(&refs).unwrap();
                crate::audio::wavio::write_mono_f32(&refs.join("own.wav"), &[0.1; 24000], 24000).unwrap();
            }
            let id = b.id.clone();
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            let mut sides = [Some("Reader".to_owned()), None].map(|voice| sp::AbSide {
                engine: "higgs".into(), voice, ..Default::default()
            });
            let response = scoped_ab_takes(&p, &pid, &id, &sides, &|_| {
                RENDER.set(Some(Box::new(|snapshot, n| {
                    Ok((vec![0.2; 4800], serde_json::Value::Null, sp::Take {
                        n, engine: snapshot.tag(), duration: 0.2, ..Default::default()
                    }))
                })));
            }).unwrap();
            assert_eq!(response["takes"], json!([1, 2]));
            sides[0].take = 1;
            sides[1].take = 2;
            let saved = crate::speech::load(&p.workspace, &pid).unwrap();
            for (index, side) in sides.iter().enumerate() {
                let mut vote = saved.clone();
                let b = vote.block_mut(&id).unwrap();
                b.ab.push(sp::AbVote { sides: sides.to_vec(), picked: Some(index) });
                b.engine = Some(side.engine.clone());
                if side.voice.is_some() {
                    b.voice.clone_from(&side.voice);
                }
                b.active = Some(side.take);
                let parsed = api::parse_put(json!(vote)).unwrap();
                crate::speech::storage::try_edit(&p.workspace, &pid, |was| api::apply_put(&p, parsed, was)).unwrap();
                let mut actual = crate::speech::load(&p.workspace, &pid).unwrap();
                let picked = &actual.chapters[0].blocks[1];
                assert_eq!(picked.own_ref, project.chapters[0].blocks[1].own_ref);
                assert_eq!(picked.active, Some(side.take));
                let key = block_key(&p, &actual, picked).unwrap();
                assert_eq!(picked.takes[index].key, key, "{single}/{own}/{index}");
                assert_eq!(super::super::judged_takes(picked, &[side.take], &key).count(), 1);
                assert_eq!(sp::comparison_replaces_reference(&actual, picked), index == 0);
                let ordinary = picked.clone().for_render();
                assert!(!sp::comparison_replaces_reference(&actual, &ordinary));
                assert_eq!(ordinary.own_ref, project.chapters[0].blocks[1].own_ref);
                let editor_key = |book: &sp::SpeechProject, block: &sp::Block| {
                    sp::synth_key(book, block, "Reader", "higgs:q8_0", 12.0, "")
                };
                let initial = editor_key(&project, &project.chapters[0].blocks[1]);
                assert_eq!(editor_key(&actual, picked), initial);
                assert_eq!(editor_key(&actual, &ordinary), initial);
                assert_eq!(block_key(&p, &actual, &ordinary).unwrap() == key, index != 0);
                assert!(!sp::active_approved(picked));
                assert!(export_check(&p, &pid, &actual).is_empty(), "{single}/{own}/{index}");
                if own {
                    actual.block_mut(&id).unwrap().own_ref.as_mut().unwrap().file = "changed.wav".into();
                } else {
                    actual.chapters[0].blocks[0].takes[0].file = "changed.flac".into();
                    if index == 0 {
                        let first = &mut actual.chapters[0].blocks[0];
                        first.takes.push(sp::Take {
                            n: 2, file: "retake.flac".into(), duration: 1.0, ..Default::default()
                        });
                        first.active = Some(2);
                        let winner = &actual.chapters[0].blocks[1];
                        assert_ne!(editor_key(&actual, winner), initial);
                        assert_eq!(block_key(&p, &actual, winner).unwrap(), key);
                        assert_eq!(sp::status_for(&actual, winner, &key), "ready");
                        assert_ne!(block_key(&p, &actual, &ordinary).unwrap(), key);
                        // A newly uploaded reference, unlike the unused
                        // predecessor, is an edit to the selected block.
                        actual.block_mut(&id).unwrap().own_ref = Some(sp::OwnRef {
                            file: "new.wav".into(), whole: true, ..Default::default()
                        });
                    }
                }
                let b = &actual.chapters[0].blocks[1];
                if own {
                    assert!(!sp::comparison_replaces_reference(&actual, b));
                    assert_ne!(editor_key(&actual, b), initial);
                    assert_eq!(block_key(&p, &actual, b).unwrap(),
                        super::super::key_for_text(&p, &actual, b, &b.text));
                }
                assert_eq!(sp::status_for(&actual, b, &block_key(&p, &actual, b).unwrap()), "stale");
            }
        }
    }

    #[test]
    fn a_spoken_comparison_over_a_silent_drama_block_is_checked_and_exported() {
        use super::super::{export_selection, judged_takes, render_snapshot_tests::RENDER, scoped_ab_takes};
        let root = tempfile::tempdir().unwrap();
        let (p, _) = cloud_order_tests::fixture(root.path());
        let model = p.models_root.join("higgs-q8_0");
        fs::create_dir_all(&model).unwrap();
        fs::write(model.join("q8_0.gguf"), b"marker").unwrap();
        fs::write(p.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
        fs::create_dir_all(&p.voices_dir).unwrap();
        fs::write(p.voices_dir.join("Reader.wav"), b"sample").unwrap();
        voices::write_transcript(&p.voices_dir, "Reader", "Reference").unwrap();
        let mut project = sp::from_text("Book", "Hello.", "N");
        project.settings.engine = models::DRAMA_TTS.into();
        project.settings.voice = Some("Reader".into());
        project.settings.one_voice = true;
        project.settings.auto_stress = false;
        project.chapters[0].blocks[0].text = "(тихо)".into();
        let b = &project.chapters[0].blocks[0];
        let id = b.id.clone();
        let pid = sp::new_id();
        assert!(sp::silent_for(&project, b));
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let mut sides = [Some("Reader".to_string()), None].map(|voice| sp::AbSide {
            engine: "higgs".into(), voice, ..Default::default()
        });
        scoped_ab_takes(&p, &pid, &id, &sides, &|_| {
            RENDER.set(Some(Box::new(|snapshot, n| {
                Ok((vec![0.2; 4800], serde_json::Value::Null, sp::Take {
                    n, engine: snapshot.tag(), voice: "Reader".into(), text: "(тихо)".into(), duration: 0.2,
                    ..Default::default()
                }))
            })));
        }).unwrap();
        let mut vote = crate::speech::load(&p.workspace, &pid).unwrap();
        sides[0].take = 1;
        sides[1].take = 2;
        let b = vote.block_mut(&id).unwrap();
        b.active = Some(1);
        b.engine = Some("higgs".into());
        b.voice = Some("Reader".into());
        b.ab.push(sp::AbVote { sides: sides.to_vec(), picked: Some(0) });
        let parsed = api::parse_put(json!(vote)).unwrap();
        crate::speech::storage::try_edit(&p.workspace, &pid, |was| api::apply_put(&p, parsed, was)).unwrap();
        let mut actual = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &actual.chapters[0].blocks[0];
        let key = block_key(&p, &actual, b).unwrap();
        assert!(!sp::silent_for(&actual, b));
        assert_eq!(sp::status_for(&actual, b, &key), "ready");
        assert_eq!(judged_takes(b, &[1], &key).count(), 1);
        let (blocks, problems) = export_selection(&p, &pid, &actual, None).unwrap();
        assert!(problems.is_empty());
        assert_eq!(blocks.len(), 1);
        let old = b.takes[0].clone();
        let voiced = sp::Take { comparison: sp::voted_comparison(&actual, b).cloned(), ..Default::default() };
        let b = actual.block_mut(&id).unwrap();
        add_take(b, &old, "patched.flac".into(), 1, 0.2, key.clone(), "тихо".into(), &voiced, false).unwrap();
        b.active = Some(3);
        let b = &actual.chapters[0].blocks[0];
        assert_eq!(actual.engine_of(b), "higgs");
        assert_eq!(block_key(&p, &actual, b).unwrap(), key);
        assert_eq!(judged_takes(b, &[3], &key).count(), 1);
    }

    #[test]
    fn comparison_keeps_one_reference_scope_until_both_sides_finish_or_fail() {
        use super::super::{render_snapshot_tests::RENDER, scoped_ab_takes};
        use std::cell::{Cell, RefCell};

        for rotate in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, _) = cloud_order_tests::fixture(root.path());
            let model = p.models_root.join("higgs-q8_0");
            fs::create_dir_all(&model).unwrap();
            fs::write(model.join("q8_0.gguf"), b"marker").unwrap();
            fs::write(p.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
            let mut project = sp::from_text("Book", "Hello.", "N");
            project.settings.engine = supertonic::ENGINE.into();
            project.settings.auto_stress = false;
            project.settings.one_voice = false;
            let pid = sp::new_id();
            let id = project.chapters[0].blocks[0].id.clone();
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            let sides = [0, 1].map(|_| sp::AbSide {
                engine: "higgs".into(), voice: Some("A".into()), ..Default::default()
            });
            fs::create_dir_all(&p.voices_dir).unwrap();
            fs::write(p.voices_dir.join("A.wav"), b"original").unwrap();
            voices::write_transcript(&p.voices_dir, "A", "Original.").unwrap();
            voices::write_card(&p.voices_dir, "A", &VoiceCard { rotate, ..Default::default() }).unwrap();
            let cuts = Rc::new(Cell::new(0));
            let pieces = Rc::new(RefCell::new(Vec::new()));
            let result = scoped_ab_takes(&p, &pid, &id, &sides, &|_| {
                let dir = p.voices_dir.clone();
                let cuts = cuts.clone();
                let pieces = pieces.clone();
                RENDER.set(Some(Box::new(move |snapshot, n| {
                    let library = RenderVoice::capture_with(&dir, "A", Some((10.0, n)), |folder, _, _, _| {
                        cuts.set(cuts.get() + 1);
                        let piece = folder.join(".piece.wav");
                        fs::copy(folder.join("A.wav"), &piece).unwrap();
                        Ok((piece, None))
                    })?;
                    let (path, _) = library.piece();
                    let reference = EngineReference::capture(&dir, models::DRAMA_TTS, &path,
                        Some(library.piece_revision()), |_, _| panic!("unexpected conversion"))?;
                    pieces.borrow_mut().push(path);
                    ReferenceJob::keep(Some(library), reference);
                    if rotate && n == 2 {
                        return Err("second side failed".into());
                    }
                    Ok((vec![0.2; 4800], serde_json::Value::Null, sp::Take {
                        n, engine: snapshot.tag(), ..Default::default()
                    }))
                })));
            });
            if rotate {
                assert_eq!(result.unwrap_err(), "second side failed");
            } else {
                result.unwrap();
            }
            let paths = pieces.borrow();
            assert_eq!(paths.len(), 2);
            assert_eq!(paths[0] != paths[1], rotate);
            assert_eq!(cuts.get(), if rotate { 4 } else { 2 });
            assert!(paths.iter().all(|path| !path.exists()));
            assert!(ReferenceJob::current().is_none());
        }
    }

    #[test]
    fn sequential_takes_reuse_only_the_current_jobs_guarded_references() {
        use crate::audio::wavio;
        use std::cell::Cell;
        for engine in [acpp::HIGGS, audio8::ENGINE, qwen_tts::ENGINE, qwen_tts::ENGINE_STRESS] {
            let root = tempfile::tempdir().unwrap();
            let repo = root.path();
            let source = repo.join("A.wav");
            fs::write(&source, b"original").unwrap();
            voices::write_card(repo, "A", &VoiceCard { rotate: false, ..Default::default() }).unwrap();
            let cuts = Cell::new(0);
            let conversions = Cell::new(0);
            let render = |n| {
                let library = RenderVoice::capture_with(repo, "A", Some((10.0, n)), |dir, _, _, _| {
                    cuts.set(cuts.get() + 1);
                    let piece = dir.join(".piece.wav");
                    fs::copy(dir.join("A.wav"), &piece).unwrap();
                    Ok((piece, None))
                }).unwrap();
                let (path, text) = library.piece();
                let piece = ReferenceWitness::pin(path, text, Some(library.piece_revision())).unwrap();
                let reference = if qwen_tts::is_engine(engine) {
                    EngineReference::qwen(&piece.path, piece.revision.clone(), |_, mono, sr, _| {
                        conversions.set(conversions.get() + 1);
                        wavio::write_mono_f32(mono, &[0.25; 240], sr)
                    })
                } else {
                    piece.bind(repo, engine, |dir, _| {
                        let sent = dir.join("prepared.wav");
                        if !sent.exists() {
                            conversions.set(conversions.get() + 1);
                            wavio::write_mono_f32(&sent, &[0.5; 240], 24_000)?;
                        }
                        Ok(sent)
                    })
                }.unwrap();
                let paths = [library.audio().to_owned(), piece.path.clone(), reference.input.clone(), reference.sent.clone()];
                drop(piece);
                ReferenceJob::keep(Some(library), reference);
                paths
            };
            let job = SynthesisSession::default();
            let first = render(1);
            assert_eq!(first, render(2));
            assert_eq!((cuts.get(), conversions.get()), (2, 2));
            assert!(first.iter().all(|path| path.is_file()));
            drop(job);
            assert!(first.iter().all(|path| !path.exists()));
            let next = SynthesisSession::default();
            let second = render(3);
            assert_ne!(first[2], second[2]);
            assert_eq!((cuts.get(), conversions.get()), (4, 4));
            drop(next);
            assert!(second.iter().all(|path| !path.exists()));
        }
    }

    #[test]
    fn only_active_renders_keep_private_library_inputs_and_derivatives() {
        use crate::audio::wavio;
        for engine in [acpp::HIGGS, audio8::ENGINE, qwen_tts::ENGINE, qwen_tts::ENGINE_STRESS] {
            let root = tempfile::tempdir().unwrap();
            let repo = root.path();
            let source = repo.join("A.wav");
            wavio::write_mono_f32(&source, &[0.25; 240], 24_000).unwrap();
            let library = RenderVoice::capture(repo, "A").unwrap();
            let capture = || {
                if qwen_tts::is_engine(engine) {
                    EngineReference::qwen(library.audio(), library.recording_revision().to_owned(), |_, mono, sr, _| {
                        wavio::write_mono_f32(mono, &[0.25; 240], sr)
                    })
                } else {
                    EngineReference::capture(repo, engine, library.audio(), Some(library.recording_revision()), |dir, _| {
                        let sent = dir.join("prepared.wav");
                        if !sent.exists() {
                            wavio::write_mono_f32(&sent, &[0.5; 240], 24_000)?;
                        }
                        Ok(sent)
                    })
                }.unwrap()
            };
            let first = capture();
            let last = capture();
            let input = first.input.clone();
            let sent = first.sent.clone();
            assert_eq!(last.input, input);
            assert_eq!(last.sent, sent);
            let bundle = library.audio().to_owned();
            drop(library);
            fs::remove_file(&source).unwrap();
            assert!(!bundle.exists());
            drop(first);
            last.verify().unwrap();
            assert!(input.is_file() && sent.is_file());
            drop(last);
            assert!(!input.exists() && !sent.exists(), "{engine}");
            assert!(!input.parent().unwrap().exists());
        }
    }

    #[test]
    fn audio8_raw_inputs_are_private_bounded_and_pinned_while_in_use() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path();
        let source = repo.join("source.wav");
        let capture = |n: u8| {
            fs::write(&source, [n]).unwrap();
            EngineReference::capture(repo, audio8::ENGINE, &source, None, |dir, _| {
                let prepared = dir.join(format!("{n}.wav"));
                fs::write(&prepared, [n, n]).unwrap();
                Ok(prepared)
            }).unwrap()
        };
        let held = capture(0);
        let first = held.input.clone();
        let derivative = held.sent.clone();
        let evicted = capture(1).input.clone();
        let mut leases = Vec::new();
        for n in 2..=6 {
            let reference = capture(n);
            assert!(!reference.input.starts_with(acpp::reference_cache(repo)));
            reference.verify().unwrap();
            if n >= 3 {
                leases.push(reference);
            }
        }
        held.verify().unwrap();
        assert!(!evicted.exists());
        assert!(!acpp::reference_cache(repo).join("1.wav").exists());
        drop(held);
        assert!(!first.exists());
        assert!(!derivative.exists());
        assert_eq!(fs::read_dir(acpp::reference_cache(repo)).unwrap().count(), 4);
        drop(leases);
        assert_eq!(fs::read_dir(acpp::reference_cache(repo)).unwrap().count(), 0);
    }

    #[test]
    fn substituted_derivative_is_rejected_on_first_use_and_after_warm_reuse() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path();
        let source = repo.join("A.wav");
        fs::write(&source, b"reference").unwrap();
        let shared = acpp::reference_cache(repo);
        fs::create_dir_all(&shared).unwrap();
        let cached = shared.join("derivative.wav");
        fn prepare(dir: &Path, input: &Path) -> Result<PathBuf, String> {
            let path = dir.join("derivative.wav");
            if !path.exists() {
                assert_eq!(fs::read(input).unwrap(), b"reference");
                fs::write(&path, b"prepared").unwrap();
            }
            Ok(path)
        }
        let capture = |engine| EngineReference::capture(repo, engine, &source, None, prepare);
        fs::write(&cached, b"replaced").unwrap();
        assert!(capture(acpp::HIGGS).is_err());
        assert!(!cached.exists());
        let first = capture(acpp::HIGGS).unwrap();
        let input = first.input.clone();
        // Keep a job lease across the simulated prune and retries, but
        // release the renderer's read handles before modifying the files.
        let lease = first._private.clone();
        drop(first);
        fs::write(&cached, b"replaced").unwrap();
        assert!(capture(audio8::ENGINE).is_err());
        assert!(!cached.exists());
        capture(audio8::ENGINE).unwrap().verify().unwrap();
        fs::write(&input, b"corrupted").unwrap();
        assert!(capture(acpp::HIGGS).is_err());
        assert!(!input.exists());
        capture(acpp::HIGGS).unwrap().verify().unwrap();
        assert_eq!(fs::read(&input).unwrap(), b"reference");
        assert_eq!(fs::read(&cached).unwrap(), b"prepared");
        // A cold bind prunes both old paths. Preparing before bind would lose the input.
        let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(31 * 86400);
        for path in [&cached, &input] {
            File::options().write(true).open(path).unwrap().set_modified(aged).unwrap();
        }
        let (paths, _) = cloud_order_tests::fixture(repo);
        let pid = sp::new_id();
        let refs = paths.workspace.join(&pid).join("refs");
        fs::create_dir_all(&refs).unwrap();
        fs::copy(&source, refs.join("sample.wav")).unwrap();
        let mut book = sp::from_text("Book", "<|style:whispering|> Hello.", "Reader");
        book.settings.engine = acpp::HIGGS.into();
        book.settings.lang = "en".into();
        book.settings.auto_stress = false;
        book.chapters[0].blocks[0].own_ref = Some(sp::OwnRef {
            file: "sample.wav".into(), whole: true, text: "reference".into(),
        });
        let block = book.blocks().next().unwrap();
        let (_, _, take, recording) = super::super::synth_local_using(
            &paths, &pid, &book, block, 1, &[], Some(&block.text), None,
            |_| {
                fs::remove_file(&cached).unwrap();
                fs::remove_file(&input).unwrap();
                Ok(())
            }, prepare,
            |_, req, _| {
                assert_eq!(req.ref_wav, Some(input.as_path()));
                assert_eq!(fs::read(&input).unwrap(), b"reference");
                assert_eq!(fs::read(&cached).unwrap(), b"prepared");
                assert!(req.text.contains("<|style:whispering|>"));
                Ok(crate::engines::tts_host::Synth {
                    samples: vec![0.2; 4800], sr: 24_000, seed: 1, temperature: req.params.temperature,
                    defects: Vec::new(), seconds: 0.1, flawed: None, reference_digest: None,
                })
            },
            |_, _| panic!("no render snapshot"),
            |samples| super::super::fit_to_cue(&book, block, samples),
        ).unwrap();
        assert!(recording.is_none());
        let saved = serde_json::to_value(take.origin).unwrap();
        assert_eq!(saved["voice"]["audio_revision"], audio_revision(&cached).unwrap());
        assert!(saved["direction_digest"].is_string());
        assert!(saved["language"].is_null());
        assert_eq!(take.spoken_lang.as_deref(), Some("en"));
        let cold = capture(acpp::HIGGS).unwrap();
        assert_eq!(cold.input, input);
        assert_eq!(fs::read(&cold.sent).unwrap(), b"prepared");
        cold.verify().unwrap();
        drop(lease);
        cold.verify().unwrap();
        drop(cold);
        assert!(!input.exists());
        assert!(!cached.exists());
    }

    #[test]
    #[cfg(any(target_os = "linux", target_vendor = "apple", target_os = "freebsd"))]
    fn intermediate_reference_link_cannot_be_redirected_and_restored() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        for (dir, bytes) in [("good", b"data"), ("other", b"fake")] {
            fs::create_dir(base.join(dir)).unwrap();
            fs::write(base.join(dir).join("input"), bytes).unwrap();
        }
        let middle = base.join("middle");
        let saved = base.join("saved");
        symlink("good", &middle).unwrap();
        symlink("middle", base.join("entry")).unwrap();
        let input = base.join("entry/input");
        let direct = RenderInput::open(&base.join("good/input")).unwrap();
        let guard = RenderInput::open(&input).unwrap();
        fs::write(base.join("good/sibling"), b"ordinary cache write").unwrap();
        guard.verify(&input).unwrap();
        fs::rename(&middle, &saved).unwrap();
        symlink("other", &middle).unwrap();
        assert_eq!(fs::read(&input).unwrap(), b"fake");
        fs::rename(saved, middle).unwrap();
        assert_eq!(fs::read(&input).unwrap(), b"data");
        assert!(guard.verify(&input).is_err());
        direct.verify(&base.join("good/input")).unwrap();
        RenderInput::open(&input).unwrap().verify(&input).unwrap();
    }

    #[test]
    #[cfg(any(target_os = "linux", target_vendor = "apple", target_os = "freebsd"))]
    fn restoring_the_cache_directory_cannot_hide_a_different_engine_input() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path();
        let source = repo.join("source.wav");
        fs::write(&source, b"sample").unwrap();
        let cache = acpp::reference_cache(repo);
        let capture = || EngineReference::capture(repo, acpp::HIGGS, &source, None, |dir, _| {
            let prepared = dir.join("prepared.wav");
            if !prepared.exists() {
                fs::write(&prepared, b"prepared").unwrap();
            }
            Ok(prepared)
        }).unwrap();
        let reference = capture();
        let saved = repo.join("saved");
        fs::rename(&cache, &saved).unwrap();
        fs::create_dir(&cache).unwrap();
        fs::write(&reference.sent, b"other").unwrap();
        assert_eq!(fs::read(&reference.sent).unwrap(), b"other");
        fs::rename(&cache, repo.join("other")).unwrap();
        fs::rename(&saved, &cache).unwrap();
        assert_eq!(fs::read(&reference.sent).unwrap(), b"prepared");
        assert!(reference.verify().is_err());
        capture().verify().unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn engine_input_replacement_and_restore_invalidates_the_render() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path();
        let source = repo.join("A.wav");
        fs::write(&source, b"sample").unwrap();
        let capture = || EngineReference::capture(repo, acpp::HIGGS, &source, None, |dir, _| {
            let prepared = dir.join("prepared.wav");
            if !prepared.exists() {
                fs::write(&prepared, b"render").unwrap();
            }
            Ok(prepared)
        }).unwrap();
        for replace in [false, true] {
            for derivative in [false, true] {
                let reference = capture();
                let path = if derivative { &reference.sent } else { &reference.input };
                let original = fs::read(path).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(10));
                if replace {
                    let saved = path.with_extension("saved");
                    fs::rename(path, &saved).unwrap();
                    fs::write(path, b"edited").unwrap();
                    fs::rename(saved, path).unwrap();
                } else {
                    fs::write(path, b"edited").unwrap();
                    fs::write(path, &original).unwrap();
                }
                assert_eq!(fs::read(path).unwrap(), original);
                assert!(reference.verify().is_err());
                capture().verify().unwrap();
            }
        }
    }

    #[test]
    #[cfg(windows)]
    fn reference_route_is_pinned_through_engine_use() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("references");
        let saved = root.path().join("saved");
        fs::create_dir(&parent).unwrap();
        let path = parent.join("sample.wav");
        fs::write(&path, b"original").unwrap();
        let held = RenderInput::open(&path).unwrap();
        assert!(fs::rename(&parent, &saved).is_err());
        held.verify(&path).unwrap();
        drop(held);
        fs::rename(parent, saved).unwrap();
    }

    #[test]
    #[cfg(any(target_os = "linux", target_vendor = "apple", target_os = "freebsd"))]
    fn reference_needs_search_but_not_listing_rights_on_ancestors() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("traverse");
        let child = parent.join("library");
        let moved = root.path().join("moved");
        fs::create_dir_all(&child).unwrap();
        let source = child.join("voice.wav");
        fs::write(&source, b"recording").unwrap();
        let original = parent.metadata().unwrap().permissions();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o111)).unwrap();
        let held = RenderInput::open(&source).unwrap();
        assert_eq!(fs::read(&source).unwrap(), b"recording");
        held.verify(&source).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        fs::rename(&parent, &moved).unwrap();
        fs::rename(&moved, &parent).unwrap();
        let changed = held.verify(&source);
        fs::set_permissions(&parent, original).unwrap();
        assert!(changed.is_err());
    }

    #[test]
    fn windows_cloud_placeholders_do_not_redirect_lookup() {
        for tag in [0x9000_001a, 0x9000_101a, 0x9000_f01a] {
            assert!(!RenderInput::name_surrogate(tag));
        }
        assert!(RenderInput::name_surrogate(0xa000_0003)); // mount point
        assert!(RenderInput::name_surrogate(0xa000_000c)); // symlink
    }

    #[test]
    #[cfg(windows)]
    fn nested_junctions_are_usable_and_pinned_without_symlink_privileges() {
        use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT};

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn DeviceIoControl(
                handle: *mut std::ffi::c_void, code: u32, input: *const std::ffi::c_void, input_len: u32,
                output: *mut std::ffi::c_void, output_len: u32, returned: *mut u32, overlapped: *mut std::ffi::c_void,
            ) -> i32;
        }
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("library");
        let alias = root.path().join("alias");
        let route = root.path().join("voices");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("A.wav"), b"original").unwrap();
        for (link, destination) in [(&alias, &target), (&route, &alias)] {
            fs::create_dir(link).unwrap();
            let handle = File::options().write(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(link).unwrap();
            // Mount-point REPARSE_DATA_BUFFER: offsets and lengths are bytes
            // relative to PathBuffer, excluding each UTF-16 terminator.
            const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xa0000003;
            const FSCTL_SET_REPARSE_POINT: u32 = 0x900a4;
            let absolute = std::path::absolute(destination).unwrap();
            let wide: Vec<_> = absolute.as_os_str().encode_wide().collect();
            let prefix: Vec<_> = r"\\?\".encode_utf16().collect();
            let print = wide.strip_prefix(prefix.as_slice()).unwrap_or(&wide);
            let substitute: Vec<_> = r"\??\".encode_utf16().chain(print.iter().copied()).collect();
            let sub_len = u16::try_from(substitute.len() * 2).unwrap();
            let print_len = u16::try_from(print.len() * 2).unwrap();
            let mut data = IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes().to_vec();
            for word in [12 + sub_len + print_len, 0, 0, sub_len, sub_len + 2, print_len].into_iter()
                .chain(substitute).chain([0]).chain(print.iter().copied()).chain([0])
            {
                data.extend_from_slice(&word.to_le_bytes());
            }
            let mut returned = 0;
            // SAFETY: synchronous call with a live handle to an empty test
            // directory and an initialized input buffer of the supplied length.
            let ok = unsafe {
                DeviceIoControl(handle.as_raw_handle(), FSCTL_SET_REPARSE_POINT, data.as_ptr().cast(),
                    data.len() as u32, std::ptr::null_mut(), 0, &mut returned, std::ptr::null_mut())
            };
            assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
        }
        let path = route.join("A.wav");
        let held = RenderInput::open(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert!(fs::remove_dir(&route).is_err());
        assert!(fs::remove_dir(&alias).is_err());
        assert!(fs::rename(&target, root.path().join("other")).is_err());
        held.verify(&path).unwrap();
        drop(held);
        fs::remove_dir(&route).unwrap();
        fs::remove_dir(&alias).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn stable_directory_links_are_usable_but_pinned_during_render() {
        use std::os::windows::fs::symlink_dir;
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("library");
        let alias = root.path().join("alias");
        let route = root.path().join("voices");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("A.wav"), b"original").unwrap();
        if let Err(error) = symlink_dir(&target, &alias) {
            if error.raw_os_error() == Some(1314) {
                eprintln!("directory symlink privilege unavailable: {error}");
                return;
            }
            panic!("{error}");
        }
        symlink_dir("alias", &route).unwrap();
        let path = route.join("A.wav");
        let guard = RenderInput::open(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert!(fs::remove_dir(&alias).is_err());
        assert!(fs::remove_dir(&route).is_err());
        assert!(fs::rename(&target, root.path().join("other")).is_err());
        guard.verify(&path).unwrap();
        drop(guard);
        fs::remove_dir(&alias).unwrap();
        fs::remove_dir(&route).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn qwen_rejects_host_cache_after_a_restored_substitution() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("raw.wav");
        fs::write(&source, b"original").unwrap();
        let captured = || EngineReference::qwen(&source, audio_revision(&source).unwrap(), |_, mono, sr, _| {
            crate::audio::wavio::write_mono_f32(mono, &[0.25; 240], sr)
        }).unwrap();
        let first = captured();
        let stamp = first.input.metadata().unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        fs::write(&first.input, b"replaced").unwrap();
        File::options().write(true).open(&first.input).unwrap().set_modified(stamp).unwrap();
        assert_eq!(fs::read(&first.input).unwrap(), b"replaced");
        fs::write(&first.input, b"original").unwrap();
        File::options().write(true).open(&first.input).unwrap().set_modified(stamp).unwrap();
        assert!(first.verify().is_err());
        let retry = captured();
        assert_ne!(first.input, retry.input);
        retry.verify().unwrap();
        assert_eq!(retry.input, captured().input);
    }

    #[test]
    fn qwen_rejects_either_substituted_conversion_and_retries_cleanly() {
        use crate::audio::wavio;
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.wav");
        for replace in [1, 2] {
            fs::write(&source, [replace]).unwrap();
            let raw = audio_revision(&source).unwrap();
            let mut calls = 0;
            let result = EngineReference::qwen(&source, raw.clone(), |_, path, sr, _| {
                calls += 1;
                wavio::write_mono_f32(path, &[0.25; 240], sr)?;
                if calls == replace {
                    wavio::write_mono_f32(path, &[0.75; 240], sr)?;
                }
                Ok(())
            });
            assert_eq!(calls, 2);
            assert!(result.is_err());
            let retry = EngineReference::qwen(&source, raw.clone(), |_, path, sr, _| {
                wavio::write_mono_f32(path, &[0.25; 240], sr)
            }).unwrap();
            assert_eq!(fs::read(&retry.sent).unwrap(), wavio::encode_wav(&[0.25; 240], 24_000, 1));
            let warm = EngineReference::qwen(&source, raw, |_, _, _, _| panic!("reconverted")).unwrap();
            assert_eq!(warm.input, retry.input);
        }
    }

    #[test]
    fn qwen_reconstruction_does_not_attest_to_the_hosts_separate_decode() {
        let root = tempfile::tempdir().unwrap();
        let sent = root.path().join("sent.wav");
        fs::write(&sent, crate::audio::wavio::encode_wav(&[0.25; 240], 24_000, 1)).unwrap();
        for engine in [qwen_tts::ENGINE, qwen_tts::ENGINE_STRESS] {
            let mut attempt = Attempt::new(engine, digest("model"), WeightOrigin::Unknown,
                VoiceOrigin::NoReference, "en", None);
            attempt.set_reference(Some(&sent), None, false).unwrap();
            let origin = attempt.finish(Some(&sent), None, vec![(1.0, 4)], 1.0).unwrap();
            assert!(matches!(origin, TakeOrigin::Rendered { voice: VoiceOrigin::Unknown, .. }));
        }
        let preset = VoiceOrigin::Preset { id: digest("speaker") };
        let attempt = Attempt::new(qwen_tts::ENGINE, digest("model"), WeightOrigin::Unknown,
            preset.clone(), "en", None);
        let origin = attempt.finish(None, None, vec![(1.0, 4)], 1.0).unwrap();
        assert!(matches!(origin, TakeOrigin::Rendered { voice, .. } if voice == preset));
    }

    #[test]
    fn qwen_requires_the_same_host_reference_on_every_phrase() {
        let root = tempfile::tempdir().unwrap();
        let sent = root.path().join("sent.wav");
        let encoded = crate::audio::wavio::encode_wav(&[0.25; 240], 24_000, 1);
        fs::write(&sent, &encoded).unwrap();
        fs::write(root.path().join("A.wav"), b"original").unwrap();
        voices::write_card(root.path(), "A", &VoiceCard { license: "CC-BY-4.0".into(), ..Default::default() }).unwrap();
        let library = RenderVoice::capture(root.path(), "A").unwrap();
        let actual = Some(blake3::hash(&encoded));
        let other = Some(blake3::hash(b"other"));
        for engine in [qwen_tts::ENGINE, qwen_tts::ENGINE_STRESS] {
            for (source, continued) in [(Some(&library), false), (None, false), (None, true)] {
                for (phrases, witnessed) in [
                    ([actual, actual, actual], true),
                    ([other, other, other], false),
                    ([actual, other, actual], false),
                    ([actual, None, actual], false),
                    ([None, actual, actual], false),
                ] {
                    let mut attempt = Attempt::new(engine, digest("model"), WeightOrigin::Unknown,
                        VoiceOrigin::NoReference, "en", None);
                    attempt.set_reference(Some(&sent), source, continued).unwrap();
                    let expected = if witnessed { attempt.voice.clone() } else { VoiceOrigin::Unknown };
                    if witnessed && source.is_some() {
                        assert!(matches!(expected, VoiceOrigin::Library { restrictions: Restrictions::DeclaredAttribution, .. }));
                    }
                    for phrase in phrases {
                        attempt.host_reference.observe(phrase);
                    }
                    let origin = attempt.finish(Some(&sent), None, vec![(1.0, 9)], 1.0).unwrap();
                    assert!(matches!(origin, TakeOrigin::Rendered { voice, .. } if voice == expected));
                }
            }
        }
    }

    #[test]
    fn qwen_only_uses_host_evidence_from_the_winning_fit_attempt() {
        use super::super::{synth_local_using, Fitted, SR};
        use crate::{audio::wavio, engines::tts_host};
        let root = tempfile::tempdir().unwrap();
        let (paths, _) = cloud_order_tests::fixture(root.path());
        let pid = sp::new_id();
        let refs = paths.workspace.join(&pid).join("refs");
        fs::create_dir_all(&refs).unwrap();
        let source = refs.join("sample.wav");
        let samples = [0.25; 240];
        wavio::write_mono_f32(&source, &samples, SR).unwrap();
        let held = EngineReference::qwen(&source, audio_revision(&source).unwrap(), |_, mono, sr, _| {
            wavio::write_mono_f32(mono, &samples, sr)
        }).unwrap();
        let digest = blake3::hash(&wavio::encode_wav(&samples, SR as i32, 1));
        let mut project = sp::from_text("Book", "Hello.", "N");
        project.settings.auto_stress = false;
        project.settings.lang = "en".into();
        project.settings.one_voice = true;
        project.settings.voice = Some("A".into());
        project.chapters[0].blocks[0].own_ref = Some(sp::OwnRef {
            file: "sample.wav".into(), whole: true, ..Default::default()
        });
        for engine in [qwen_tts::ENGINE, qwen_tts::ENGINE_STRESS] {
            project.settings.engine = engine.into();
            let block = &project.chapters[0].blocks[0];
            for (accept, matching) in [(false, 1), (true, 2), (false, 2), (true, 1)] {
                let mut calls = 0;
                let (_, _, take, recording) = synth_local_using(&paths, &pid, &project, block, 1, &[], Some("Hello."), None,
                    |_| Ok(()), |_, _| panic!("unexpected preparation"),
                    |_, req, _| {
                        calls += 1;
                        assert_eq!(req.ref_wav, Some(held.input.as_path()));
                        let used = if calls == matching {
                            audio_revision(req.ref_wav.unwrap())?
                        } else {
                            blake3::hash(b"other").to_hex().to_string()
                        };
                        Ok(tts_host::Synth {
                            samples: vec![0.2; calls * 4800], sr: SR as i32, seed: calls as u64,
                            temperature: req.params.temperature, defects: Vec::new(), seconds: 0.1, flawed: None,
                            reference_digest: Some(used),
                        })
                    },
                    |_, _| panic!("unexpected snapshot"),
                    |samples| {
                        let needed = if samples.len() == 4800 { 1.5 } else if accept { 1.0 } else { 1.8 };
                        Ok(Fitted { samples, needed, stretch: 1.0, lead: 0.0, over: needed > 1.0 })
                    },
                ).unwrap();
                assert!(recording.is_none());
                assert_eq!(calls, 2);
                assert_eq!(take.seed, if accept { 2 } else { 1 });
                let Some(TakeOrigin::Rendered { voice, .. }) = take.origin else { panic!() };
                if take.seed == matching as u64 {
                    assert_eq!(voice, VoiceOrigin::OwnRef { audio_revision: digest.to_hex().to_string() });
                } else {
                    assert_eq!(voice, VoiceOrigin::Unknown);
                }
            }
        }
    }

    #[test]
    fn prepared_library_revision_survives_an_unattested_qwen_render() {
        use super::super::{synth_local_using, fit_to_cue, SR};
        use crate::{audio::wavio, engines::tts_host};
        let root = tempfile::tempdir().unwrap();
        let (paths, _) = cloud_order_tests::fixture(root.path());
        fs::create_dir_all(&paths.voices_dir).unwrap();
        let audio = paths.voices_dir.join("Reader.wav");
        let write = |frequency: f32| {
            let samples: Vec<_> = (0..SR * 2).map(|i| (frequency * i as f32).sin() * 0.2).collect();
            wavio::write_mono_f32(&audio, &samples, SR).unwrap();
        };
        write(0.1);
        voices::write_transcript(&paths.voices_dir, "Reader", "Reference.").unwrap();
        voices::write_card(&paths.voices_dir, "Reader", &VoiceCard {
            license: "CC-BY-4.0".into(), ..Default::default()
        }).unwrap();
        let admitted = audio_revision(&audio).unwrap();
        let mut project = sp::from_text("Book", "Hello.", "N");
        project.settings.one_voice = true;
        project.settings.voice = Some("Reader".into());
        project.settings.engine = qwen_tts::ENGINE.into();
        project.settings.lang = "en".into();
        project.settings.auto_stress = false;
        let block = &project.chapters[0].blocks[0];
        for (replace, attested) in [(false, false), (true, false), (false, true), (true, true)] {
            if replace {
                write(0.2);
            }
            let actual = audio_revision(&audio).unwrap();
            let pid = sp::new_id();
            let result = synth_local_using(
                &paths, &pid, &project, block, 1, &[], Some(&block.text), None,
                |_| Ok(()), |_, _| panic!("unexpected preparation"),
                |_, req, _| {
                    let input = req.ref_wav.unwrap();
                    let reference_digest = attested.then(|| audio_revision(input)).transpose()?;
                    if replace { write(0.1); }
                    Ok(tts_host::Synth {
                        samples: vec![0.2; 4800], sr: SR as i32, seed: 1, temperature: req.params.temperature,
                        defects: Vec::new(), seconds: 0.1, flawed: None, reference_digest,
                    })
                },
                |_, _| panic!("unexpected snapshot"),
                |samples| fit_to_cue(&project, block, samples),
            );
            assert_eq!(audio_revision(&audio).unwrap(), admitted);
            assert_eq!(actual != admitted, replace);
            if replace {
                assert_eq!(result.unwrap_err(), "voice_source_changed");
                assert!(!paths.workspace.join(&pid).join("project.json").exists());
                let dir = super::super::takes_dir(&paths, &pid);
                assert!(!dir.exists() || fs::read_dir(dir).unwrap().next().is_none());
                continue;
            }
            let (_, _, take, recording) = result.unwrap();
            assert_eq!(recording.as_ref(), Some(&actual));
            let Some(TakeOrigin::Rendered { voice, .. }) = take.origin else { panic!("missing render") };
            if attested {
                assert!(matches!(voice, VoiceOrigin::Library {
                    audio_revision, restrictions: Restrictions::DeclaredAttribution, ..
                } if audio_revision == actual));
            } else {
                assert_eq!(voice, VoiceOrigin::Unknown);
            }
        }
    }

    #[test]
    fn qwen_records_the_encoded_mono_request_not_the_source_container() {
        use crate::audio::wavio;
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("sample.wav");
        let mut previous = None;
        for (rate, level) in [(44_100, 0.25f32), (24_000, 0.5), (24_000, 0.125)] {
            wavio::write_mono_f32(&source, &vec![level; rate as usize / 100], rate).unwrap();
            let library = RenderVoice::capture(root.path(), "sample").unwrap();
            let captured = EngineReference::qwen(library.audio(), audio_revision(&source).unwrap(), |input, mono, sr, channels| {
                assert_eq!(wavio::read_mono_f32(input)?.1, rate);
                assert_eq!((sr, channels), (24_000, 1));
                wavio::write_mono_f32(mono, &[level; 240], sr)
            }).unwrap();
            let expected = wavio::encode_wav(&[level; 240], 24_000, 1);
            assert_eq!(fs::read(&captured.sent).unwrap(), expected);
            let actual = local_voice(None, Some(&captured.sent), Some(&library), false).unwrap();
            let VoiceOrigin::Library { audio_revision: raw, reference_revision, .. } = actual else { panic!() };
            assert_eq!(raw, audio_revision(&source).unwrap());
            assert_ne!(raw, reference_revision);
            assert_eq!(reference_revision, blake3::hash(&expected).to_hex().to_string());
            assert_eq!(captured.witnessed_audio(Some(&raw)), Some(blake3::hash(&expected)));
            assert_eq!(captured.witnessed_audio(Some(&reference_revision)), None);
            assert_eq!(captured.witnessed_audio(None), None);
            assert_ne!(previous.as_ref(), Some(&reference_revision));
            previous = Some(reference_revision);
            let again = EngineReference::qwen(&source, raw, |_, _, _, _| panic!("reconverted")).unwrap();
            assert_eq!(again.input, captured.input);
            assert_eq!(again.sent, captured.sent);
            assert_eq!(again.witnessed_audio(Some(&audio_revision(&source).unwrap())), Some(blake3::hash(&expected)));
        }
    }

    #[test]
    fn job_reuses_project_preparations_by_revision_and_parameters_only() {
        use ProjectPreparation::{Continuation, Limited, Whole};
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("recording.wav");
        fs::write(&source, b"original").unwrap();
        let stamp = source.metadata().unwrap().modified().unwrap();
        let calls = std::cell::Cell::new(0);
        let prepare = |mode, text: &str| {
            ReferenceJob::project(&source, mode, text, |input| {
                calls.set(calls.get() + 1);
                if mode == Whole {
                    return Ok(input.to_owned());
                }
                let output = input.with_extension("prepared.wav");
                fs::copy(input, &output).unwrap();
                Ok(output)
            }).unwrap()
        };
        let job = SynthesisSession::default();
        let mut paths = Vec::new();
        for mode in [Whole, Limited(8.0f64.to_bits()), Limited(8.01f64.to_bits()), Continuation(24_000)] {
            let first = prepare(mode, "old words");
            let path = first.path.clone();
            drop(first);
            assert!(path.is_file());
            let again = prepare(mode, " new words ");
            assert_eq!(path, again.path);
            assert_eq!(again.text.as_deref(), if matches!(mode, Limited(_)) { None } else { Some("new words") });
            assert!(!paths.contains(&path));
            paths.push(path);
        }
        assert_eq!(calls.get(), 7, "one whole input and two conversions per derivative");
        fs::write(&source, b"replaced").unwrap();
        File::options().write(true).open(&source).unwrap().set_modified(stamp).unwrap();
        let changed = prepare(Continuation(24_000), "new words");
        assert_ne!(changed.path, paths[3]);
        assert_eq!(fs::read(&changed.path).unwrap(), b"replaced");
        assert_eq!(calls.get(), 9);
        assert!(!paths[0].exists());
        drop(job);
        assert!(paths.iter().all(|path| !path.exists()));
        let outstanding = changed.path.clone();
        assert!(outstanding.exists());
        drop(changed);
        assert!(!outstanding.exists());
        let _next = SynthesisSession::default();
        let fresh = prepare(Continuation(24_000), "new words");
        assert_ne!(fresh.path, outstanding);
        assert_eq!(calls.get(), 11);
    }

    #[test]
    fn project_derivatives_require_independent_matching_outputs_before_reuse() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.wav");
        fs::write(&source, b"original").unwrap();
        for mode in [ProjectPreparation::Limited(10.0f64.to_bits()), ProjectPreparation::Continuation(24_000)] {
            let job = ReferenceJob::default();
            for substitute in [0, 1] {
                let mut outputs = Vec::new();
                let result = ReferenceJob::project(&source, mode, "", |input| {
                    let output = input.with_extension("converted.wav");
                    fs::write(&output, b"converted").unwrap();
                    if outputs.len() == substitute {
                        fs::write(&output, b"unrelated").unwrap();
                    }
                    outputs.push(output.clone());
                    Ok(output)
                });
                assert!(result.is_err());
                assert_eq!(outputs.len(), 2);
                assert_ne!(outputs[0].parent(), outputs[1].parent());
                assert!(outputs.iter().all(|path| !path.exists()));
            }
            let first = ReferenceJob::project(&source, mode, "", |input| {
                let output = input.with_extension("converted.wav");
                fs::write(&output, b"converted").unwrap();
                Ok(output)
            }).unwrap();
            let path = first.path.clone();
            drop(first);
            let reuse = || ReferenceJob::project(&source, mode, "", |_| panic!("unexpected conversion"));
            assert_eq!(reuse().unwrap().path, path);
            let write = fs::write(&path, b"unrelated");
            #[cfg(windows)]
            {
                assert!(write.is_err());
                assert_eq!(fs::read(reuse().unwrap().path).unwrap(), b"converted");
            }
            #[cfg(unix)]
            {
                write.unwrap();
                assert!(reuse().is_err());
            }
            drop(job);
            assert!(!path.exists());
        }
    }

    #[test]
    fn project_cache_rejects_modified_pieces_and_releases_failed_preparations() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.wav");
        fs::write(&source, b"original").unwrap();
        let _job = SynthesisSession::default();
        let mode = ProjectPreparation::Whole;
        let mut failed = PathBuf::new();
        assert!(ReferenceJob::project(&source, mode, "", |input| {
            failed = input.to_owned();
            Err("conversion failed".into())
        }).is_err());
        assert!(!failed.exists());
        let first = ReferenceJob::project(&source, mode, "", |input| Ok(input.to_owned())).unwrap();
        let path = first.path.clone();
        drop(first);
        let write = fs::write(&path, b"replaced");
        let reuse = ReferenceJob::project(&source, mode, "", |_| panic!("unexpected conversion"));
        #[cfg(windows)]
        {
            assert!(write.is_err());
            assert_eq!(fs::read(&reuse.unwrap().path).unwrap(), b"original");
        }
        #[cfg(unix)]
        {
            write.unwrap();
            assert!(reuse.is_err());
            assert!(!path.exists());
            let retry = ReferenceJob::project(&source, mode, "", |input| Ok(input.to_owned())).unwrap();
            assert_eq!(fs::read(&retry.path).unwrap(), b"original");
        }
    }

    #[test]
    fn project_piece_is_pinned_before_model_binding() {
        let root = tempfile::tempdir().unwrap();
        let refs = root.path().join("refs");
        fs::create_dir(&refs).unwrap();
        fs::write(refs.join("sample.wav"), b"original").unwrap();
        let sample = sp::OwnRef { file: "sample.wav".into(), whole: true, ..Default::default() };
        for name in ["whole", "sample.cut.wav", "sample.continuation.wav"] {
            let snapshot = tempfile::tempdir().unwrap();
            let piece = if name == "whole" {
                super::super::own_reference(root.path(), &sample, 10.0).unwrap()
            } else {
                let path = snapshot.path().join(name);
                fs::write(&path, b"original").unwrap();
                ReferenceWitness::pin(path, None, None).unwrap()
            };
            let replaced = fs::write(&piece.path, b"replaced");
            let bound = piece.bind(root.path(), models::DRAMA_TTS, |_, _| panic!("unexpected conversion"));
            #[cfg(windows)]
            {
                assert!(replaced.is_err());
                assert_eq!(fs::read(&bound.unwrap().input).unwrap(), b"original");
            }
            #[cfg(unix)]
            {
                replaced.unwrap();
                assert!(bound.is_err());
            }
        }
    }

    #[test]
    fn invalid_own_reference_never_leaves_raw_cache_data_or_escapes_refs() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::create_dir(dir.join("refs")).unwrap();
        fs::write(dir.join("outside.wav"), b"private").unwrap();
        let job = ReferenceJob::default();
        for file in ["../outside.wav", r"..\outside.wav", "C:outside.wav", "outside.wav:stream"] {
            let sample = sp::OwnRef { file: file.into(), whole: true, ..Default::default() };
            assert!(super::super::own_reference(dir, &sample, 10.0).is_err());
            let mut book = sp::from_text("Test", "Hello", "Reader");
            book.chapters[0].blocks[0].own_ref = Some(sample);
            assert!(crate::speech::validate(&book).is_err());
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("outside.wav"), dir.join("refs/link.wav")).unwrap();
            assert!(super::super::recording_path(&dir.join("refs"), "link.wav").is_err());
        }
        assert!(job.0.projects.borrow().is_empty());
        let source = dir.join("refs/invalid.wav");
        fs::write(&source, b"invalid audio").unwrap();
        for engine in [acpp::HIGGS, audio8::ENGINE] {
            let result = EngineReference::capture(dir, engine, &source, None, |_, _| Err("invalid audio".into()));
            assert_eq!(result.err().as_deref(), Some("invalid audio"));
            assert_eq!(fs::read_dir(acpp::reference_cache(dir)).unwrap().count(), 0);
            assert_eq!(fs::read(&source).unwrap(), b"invalid audio");
        }
    }

    #[test]
    fn own_sample_continuation_and_changed_input_are_distinct() {
        let root = tempfile::tempdir().unwrap();
        let sample = sp::OwnRef { file: "PRIVATE_REFERENCE.wav".into(), text: "PRIVATE_SAMPLE".into(), whole: true };
        let dir = root.path().join("refs");
        fs::create_dir(&dir).unwrap();
        let original = dir.join(&sample.file);
        fs::write(&original, b"first").unwrap();
        let timestamp = original.metadata().unwrap().modified().unwrap();
        let job = SynthesisSession::default();
        let first = super::super::own_reference(root.path(), &sample, 10.0).unwrap();
        let path = first.path.clone();
        let repeated = super::super::own_reference(root.path(), &sample, 10.0).unwrap();
        assert_eq!(repeated.path, path);
        drop(repeated);
        let own = local_voice(None, Some(&path), None, false).unwrap();
        assert_eq!(own, VoiceOrigin::OwnRef { audio_revision: audio_revision(&path).unwrap() });
        assert_eq!(local_voice(None, Some(&path), None, true).unwrap(),
            VoiceOrigin::Continuation { audio_revision: audio_revision(&path).unwrap() });
        assert_eq!(local_voice(None, None, None, false).unwrap(), VoiceOrigin::NoReference);
        let start = || Attempt::local(root.path(), audio8::ENGINE, "audio8:q8_0", own.clone(), "en", None).unwrap();
        let attempt = start();
        fs::write(&original, b"other").unwrap();
        File::options().write(true).open(&original).unwrap().set_modified(timestamp).unwrap();
        let second = super::super::own_reference(root.path(), &sample, 10.0).unwrap();
        let replaced = second.path.clone();
        assert_ne!(path.file_name(), replaced.file_name());
        assert_eq!(fs::read(&path).unwrap(), b"first");
        assert_eq!(fs::read(&replaced).unwrap(), b"other");
        assert_ne!(own, local_voice(None, Some(&replaced), None, false).unwrap());
        let before = attempt.finish(Some(&path), None, vec![(1.0, 1)], 1.0).unwrap();
        assert!(!serde_json::to_string(&before).unwrap().contains("PRIVATE"));
        assert!(matches!(before, TakeOrigin::Rendered { voice: VoiceOrigin::OwnRef { .. }, .. }));
        let in_flight = start();
        let _snapshot = first.snapshot.clone().unwrap();
        drop(job);
        drop(first);
        fs::write(&path, b"other").unwrap();
        let changed = in_flight.finish(Some(&path), None, vec![(1.0, 1)], 1.0).unwrap();
        assert!(matches!(changed, TakeOrigin::Rendered { voice: VoiceOrigin::Unknown, .. }));
    }

    #[test]
    fn a_second_backend_or_a_switched_renderer_cannot_supply_weight_evidence() {
        let cpu = Arc::new(1);
        let gpu = Arc::new(2);
        let find = |backend, on_cpu: bool, on_gpu: bool| unique_renderer(backend, |device| match device {
            Backend::Cpu if on_cpu => Some(cpu.clone()),
            Backend::Cuda if on_gpu => Some(gpu.clone()),
            _ => None,
        });
        assert!(Arc::ptr_eq(&find(Backend::Cpu, true, false).unwrap(), &cpu));
        assert!(find(Backend::Cpu, true, true).is_none());
        assert!(find(Backend::Cuda, true, true).is_none());
        assert!(find(Backend::Cpu, false, true).is_none());
        assert!(find(Backend::Cpu, false, false).is_none());
        let root = tempfile::tempdir().unwrap();
        let (paths, _) = cloud_order_tests::fixture(root.path());
        for engine in [audio8::ENGINE, supertonic::ENGINE, models::DRAMA_TTS] {
            assert!(Binding::warming(&paths, engine, false).unwrap().is_none());
        }
    }

    #[test]
    fn warm_weight_proof_owns_the_route_until_retirement() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("models");
        let saved = root.path().join("saved");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("weights");
        fs::write(&path, b"abc").unwrap();
        let spec = FileSpec {
            url: "unused", dest_rel: "models/weights", size: 3,
            extract: crate::setup::Extract::None,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        };
        let mut files = WeightFiles::open(&[(path.clone(), &spec)]).unwrap().unwrap();
        assert!(files.verify().unwrap());
        let server = Arc::new(());
        let proof = ResidentProof::new(&server, &files);
        let open = || WeightFiles::open(&[(path.clone(), &spec)]).unwrap().unwrap();
        let mut reused = open();
        assert!(proof.reuse(&server, &mut reused).unwrap());
        assert!(Arc::ptr_eq(&proof.invalid, &reused.invalid));
        assert!(matches!(reused.evidence(Some(&server), Some(&server)).unwrap(), WeightOrigin::Verified { .. }));
        #[cfg(windows)]
        {
            assert!(proof.reuse(&server, &mut reused).unwrap());
            drop(files);
            assert!(fs::rename(&dir, &saved).is_err());
            assert!(fs::write(&path, b"xyz").is_err());
            assert!(reused.unchanged().unwrap());
        }
        #[cfg(unix)]
        drop(files);
        drop(reused);
        assert!(proof.live());
        #[cfg(windows)]
        std::thread::sleep(std::time::Duration::from_millis(30));
        fs::rename(&dir, &saved).unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(&path, b"xyz").unwrap();
        #[cfg(unix)]
        assert!(!proof.reuse(&server, &mut open()).unwrap());
        fs::rename(&dir, root.path().join("other")).unwrap();
        fs::rename(&saved, &dir).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"abc");
        assert!(!proof.reuse(&server, &mut open()).unwrap());
        assert!(!proof.live());
        fs::rename(&dir, &saved).unwrap();
        fs::remove_file(saved.join("weights")).unwrap();
    }

    #[test]
    #[cfg(any(target_os = "linux", target_vendor = "apple", target_os = "freebsd"))]
    fn restoring_model_directory_does_not_restore_weight_evidence() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("models");
        let original = root.path().join("saved");
        let path = dir.join("weights");
        fs::create_dir(&dir).unwrap();
        fs::write(&path, b"abc").unwrap();
        let spec = FileSpec {
            url: "unused", dest_rel: "models/weights", size: 3,
            extract: crate::setup::Extract::None,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        };
        let mut files = WeightFiles::open(&[(path.clone(), &spec)]).unwrap().unwrap();
        assert!(files.verify().unwrap());
        let server = Arc::new(());
        fs::rename(&dir, &original).unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(&path, b"xyz").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"xyz");
        fs::rename(&dir, root.path().join("other")).unwrap();
        fs::rename(original, dir).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"abc");
        assert_eq!(files.evidence(Some(&server), Some(&server)).unwrap(), WeightOrigin::Unknown);
    }

    #[test]
    fn checksum_requires_manifest_bytes_and_the_bound_instance() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("PRIVATE_WEIGHTS");
        let spec = FileSpec {
            url: "https://PRIVATE_HOST", dest_rel: "models/PRIVATE_WEIGHTS", size: 3,
            extract: crate::setup::Extract::None,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        };
        fs::write(&path, b"abc").unwrap();
        let specs = [(path.clone(), &spec)];
        let mut files = WeightFiles::open(&specs).unwrap().unwrap();
        assert!(files.verify().unwrap());
        let live = Arc::new(1);
        let replaced = Arc::new(1);
        assert_eq!(files.evidence(None, Some(&live)).unwrap(), WeightOrigin::Unknown);
        assert_eq!(files.evidence(Some(&live), Some(&replaced)).unwrap(), WeightOrigin::Unknown);
        let evidence = files.evidence(Some(&live), Some(&live)).unwrap();
        let origin = Attempt::new("audio8", "audio8:q8_0".into(), evidence, VoiceOrigin::Unknown, "en", None)
            .finish(None, None, vec![(1.0, 1)], 1.0).unwrap();
        let stored = serde_json::to_value(&origin).unwrap();
        assert_eq!(stored["weights"], json!({"status":"verified", "sha256":[spec.sha256]}));
        assert!(!stored.to_string().contains("PRIVATE"));
        let mut project = sp::from_text("Book", "Line.", "Reader");
        project.chapters[0].blocks[0].takes.push(sp::Take { origin: Some(origin.clone()), ..Default::default() });
        let mut restored: sp::SpeechProject = serde_json::from_value(serde_json::to_value(project).unwrap()).unwrap();
        sp::infer_approvals(&mut restored);
        assert_eq!(restored.chapters[0].blocks[0].takes[0].origin, Some(origin));
        let before = files.pins.clone();
        let modified = path.metadata().unwrap().modified().unwrap();
        drop(files);
        // The tiny fixture can be hashed within one Windows system clock tick.
        std::thread::sleep(std::time::Duration::from_millis(25));
        fs::write(&path, b"xyz").unwrap();
        File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        let mut after = WeightFiles::open(&specs).unwrap().unwrap();
        assert!(before != after.pins);
        assert!(!after.verify().unwrap());
    }

    #[test]
    fn even_matching_disk_weights_cannot_attest_to_a_resident_or_survive_timestamp_reuse() {
        let root = tempfile::tempdir().unwrap();
        let path = audio8::gguf(root.path());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"abc").unwrap();
        let modified = path.metadata().unwrap().modified().unwrap();
        let sha = crate::setup::sha256_file(&path, &|| false).unwrap().unwrap();
        assert_eq!(sha, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let start = || Attempt::local(root.path(), audio8::ENGINE, "audio8:q8_0", VoiceOrigin::Unknown, "en", None).unwrap();
        let before = start();
        let in_flight = start();
        let finish = |attempt: Attempt| {
            let origin = attempt.finish(None, None, vec![(1.0, 1)], 1.0).unwrap();
            assert!(matches!(origin, TakeOrigin::Rendered { weights: WeightOrigin::Unknown, .. }));
            let saved = serde_json::to_string(&origin).unwrap();
            assert!(!saved.contains("sha256") && !saved.contains("https:") && !saved.contains("verified"));
        };
        finish(before);
        fs::write(&path, b"xyz").unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        assert_eq!(path.metadata().unwrap().modified().unwrap(), modified);
        assert_ne!(crate::setup::sha256_file(&path, &|| false).unwrap().unwrap(), sha);
        finish(in_flight);
        finish(start());
    }

    #[test]
    fn only_explicit_supported_local_request_languages_are_recorded() {
        let root = tempfile::tempdir().unwrap();
        for (engine, lang, expected) in [
            (acpp::HIGGS, "fr", None),
            (models::DRAMA_TTS, "fr", None),
            (audio8::ENGINE, "fr", Some("fr")),
            (qwen_tts::ENGINE, "fr", Some("fr")),
            (qwen_tts::ENGINE_STRESS, "uk", None),
            (supertonic::ENGINE, "", Some("na")),
        ] {
            let attempt = Attempt::local(root.path(), engine, engine, VoiceOrigin::Unknown, lang, None).unwrap();
            assert_eq!(attempt.language.as_deref(), expected, "{engine}");
        }
    }

    #[test]
    fn supertonic_tempo_and_delivery_use_the_filtered_request() {
        let request = |phrase: &str| {
            let mut sent = RequestWords::default();
            sent.sent_local(supertonic::ENGINE, phrase, 1.0, None);
            sent.sent_local(supertonic::ENGINE, "two", 1.2, None);
            let mut attempt = Attempt::new(supertonic::ENGINE, "supertonic".into(),
                WeightOrigin::Unknown, VoiceOrigin::Unknown, "en", None);
            attempt.delivery(&sent.input);
            (sent.rates, attempt.direction_digest)
        };
        let clean = request("One<laugh>");
        assert_eq!(clean.0, [(1.0, 10), (1.2, 3)]);
        assert!(clean.1.is_some());
        assert_eq!(clean, request("One\u{1f642}\u{2600}<laugh>"));
        assert_ne!(clean, request("One!<laugh>"));
        let mut sent = RequestWords::default();
        sent.sent_local(acpp::HIGGS, "One\u{1f642}", 1.0, None);
        assert_eq!(sent.rates, [(1.0, 4)]);
    }

    #[test]
    fn supertonic_repair_keeps_the_adapter_transcript() {
        let engine = supertonic::ENGINE;
        let text = "One\u{1f642} cat sleeps.";
        let phrase = super::super::stx::for_engine(text, "en", engine).0;
        let mut sent = RequestWords::default();
        sent.sent_local(engine, &phrase, 1.0, None);
        assert!(!sent.input.contains('\u{1f642}'));
        assert_eq!(sent.words, phrase);
        assert_eq!(sent.finish(text, "en", engine), super::super::projected_words(text, "en", engine));
    }

    #[test]
    fn drama_rate_runs_include_each_native_prefix_but_transcripts_do_not() {
        let mut sent = RequestWords::default();
        for (phrase, rate) in [("One", 1.0), ("Two", 1.0), ("Three", 1.2)] {
            sent.sent_local(models::DRAMA_TTS, phrase, rate, Some("[très] ... doux!"));
        }
        sent.sent_local(models::DRAMA_TTS, "!", 1.2, Some("[...]"));
        let first = "[très doux] One[très doux] Two";
        let second = "[très doux] Three!";
        assert_eq!(sent.input, format!("{first}{second}"));
        assert_eq!(sent.rates, [(1.0, first.chars().count()), (1.2, second.chars().count())]);
        assert_eq!(sent.words, "One Two Three !");
    }

    #[test]
    fn delivery_covers_only_adapted_controls_and_their_positions() {
        let root = tempfile::tempdir().unwrap();
        let style = |engine: &str, text: &str, direction: Option<&str>| {
            let mut attempt = Attempt::local(root.path(), engine, engine, VoiceOrigin::Unknown, "en", direction).unwrap();
            let mut requests = RequestWords::default();
            let adapted = super::super::stx::for_engine(text, "en", engine).0;
            requests.sent_local(engine, &adapted, 1.0, direction);
            attempt.delivery(&requests.input);
            attempt.direction_digest
        };
        let higgs = style(acpp::HIGGS, "<|style:whispering|> Hello.", None);
        assert!(higgs.is_some());
        assert_eq!(higgs, style(acpp::HIGGS, "<|style:whispering|> Private speech.", None));
        assert_ne!(higgs, style(acpp::HIGGS, "<|style:shouting|> Hello.", None));
        let drama = models::DRAMA_TTS;
        let soft = style(drama, "<whisper>One</whisper> two.", Some("calm"));
        assert_ne!(soft, Some(digest("calm")));
        assert_ne!(soft, style(drama, "One <whisper>two</whisper>.", Some("calm")));
        assert_ne!(soft, style(drama, "<whisper>One</whisper> two.", Some("angry")));
        assert!(style(drama, "[laughs] Hello.", None).is_some());
        assert!(style(drama, "<|style:whispering|> Hello.", None).is_none());
        assert!(style(supertonic::ENGINE, "<laugh> Hello.", None).is_some());
        assert!(style(qwen_tts::ENGINE, "<whisper>Hello.</whisper>", None).is_none());
    }

    #[test]
    fn drama_records_only_the_style_words_in_the_native_prefix() {
        let root = tempfile::tempdir().unwrap();
        let style = |raw| {
            let attempt = Attempt::local(root.path(), models::DRAMA_TTS, models::DRAMA_TTS,
                VoiceOrigin::Unknown, "en", Some(raw)).unwrap();
            attempt.direction_digest
        };
        assert_eq!(style(" [!!!] ' - ... "), None);
        assert_eq!(style("  [slow...  très-doux, don't!] "), Some(digest("slow très-doux don't")));
        assert_eq!(style("soft, [calm]"), style("soft calm"));
    }

    #[test]
    fn interrupted_google_prefetch_retains_each_completed_response() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path();
        let mut series = SynthesisSession::default();
        let want = crate::app::google::Want { text: "word".into(), style: "soft".into(), n: 1 };
        let relative = google_path("model", "voice", "word", "soft", 1);
        let result = series.prefetch(project, "model", "voice", std::slice::from_ref(&want), |dir, written| {
            let path = dir.join(&relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            crate::audio::wavio::write_mono_f32(&path, &[0.25; 4800], super::super::SR)?;
            assert!(project.join(&relative).is_file());
            written(&want, &[0.25; 4800]);
            Err("interrupted".into())
        });
        assert_eq!(result.unwrap_err(), "interrupted");
        assert_eq!(crate::audio::wavio::read_mono_f32(&project.join(relative)).unwrap().0, vec![0.25; 4800]);
    }

    #[test]
    fn incomplete_google_write_is_quarantined_without_poisoning_a_retry() {
        use crate::audio::wavio;
        for crashed in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let project = root.path();
            let relative = google_path("model", "voice", "word", "soft", 1);
            let order = google_order("model", "voice", "word", "soft", 1);
            let mut staged = PathBuf::new();
            let mut attempt = Attempt::cloud("google", "model", Some("voice"), "soft");
            if crashed {
                let pending = recover_google(project, &relative, order).unwrap();
                staged = pending.join("interrupted").join(&relative);
                fs::create_dir_all(staged.parent().unwrap()).unwrap();
                wavio::write_mono_f32(&staged, &[0.5; 4800], super::super::SR).unwrap();
                File::options().write(true).open(&staged).unwrap().set_len(200).unwrap();
                let empty = pending.join("empty").join(&relative);
                fs::create_dir_all(empty.parent().unwrap()).unwrap();
                wavio::write_mono_f32(&empty, &[], super::super::SR).unwrap();
                assert!(!completed_google_wav(&empty).unwrap());
                assert!(empty.with_extension("incomplete").is_file());
            } else {
                let error = attempt.google_phrase(project, "model", "voice", "word", "soft", 1, |dir| {
                    staged = dir.join(&relative);
                    fs::create_dir_all(staged.parent().unwrap()).unwrap();
                    fs::write(&staged, b"RIFF").unwrap();
                    assert!(recover_google(project, &relative, order).is_err());
                    assert!(staged.exists());
                    Err("write failed".into())
                }).unwrap_err();
                assert_eq!(error, "write failed");
                assert!(staged.with_extension("incomplete").is_file());
            }
            let want = crate::app::google::Want { text: "word".into(), style: "soft".into(), n: 1 };
            let mut series = SynthesisSession::default();
            series.prefetch(project, "model", "voice", &[want], |dir, _| {
                assert!(!dir.join(&relative).exists());
                assert!(staged.with_extension("incomplete").is_file());
                Ok(())
            }).unwrap();
            assert!(!staged.exists());
            assert!(series.evidence.is_empty());
            let (samples, _) = attempt.google_phrase(project, "model", "voice", "word", "soft", 1, |dir| {
                assert_ne!(dir, project);
                let path = dir.join(&relative);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                wavio::write_mono_f32(&path, &[0.25; 4800], super::super::SR)?;
                Ok((vec![0.25; 4800], None))
            }).unwrap();
            assert_eq!(samples, vec![0.25; 4800]);
            assert!(matches!(attempt.finish(None, None, vec![(1.0, 4)], 1.0).unwrap(), TakeOrigin::Rendered { .. }));
        }
    }

    #[test]
    fn direct_google_publication_failure_recovers_before_retry_or_prefetch() {
        use crate::audio::wavio;
        for prefetch in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let project = root.path();
            let want = crate::app::google::Want { text: "word".into(), style: "soft".into(), n: 1 };
            let relative = google_path("model", "voice", "word", "soft", 1);
            let cached = project.join(&relative);
            let mut attempt = Attempt::cloud("google", "model", Some("voice"), "soft");
            let result = attempt.google_phrase(project, "model", "voice", "word", "soft", 1, |dir| {
                let path = dir.join(&relative);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                wavio::write_mono_f32(&path, &[0.25; 4800], super::super::SR)?;
                fs::create_dir(&cached).unwrap();
                Ok((vec![0.25; 4800], None))
            });
            assert!(result.is_err());
            assert!(attempt.google_phrase(project, "model", "voice", "word", "soft", 1,
                |_| panic!("cannot publish here")).is_err());
            fs::remove_dir(&cached).unwrap();
            if prefetch {
                let mut series = SynthesisSession::default();
                series.prefetch(project, "model", "voice", &[want], |dir, _| {
                    assert!(dir.join(&relative).is_file(), "would purchase a second time");
                    Ok(())
                }).unwrap();
            }
            let mut retry = Attempt::cloud("google", "model", Some("voice"), "soft");
            let (samples, _) = retry.google_phrase(project, "model", "voice", "word", "soft", 1, |dir| {
                assert_eq!(dir, project, "would purchase a second time");
                Ok((wavio::read_mono_f32(&dir.join(&relative))?.0, None))
            }).unwrap();
            assert_eq!(samples, vec![0.25; 4800]);
            assert_eq!(retry.finish(None, None, vec![(1.0, 4)], 1.0).unwrap(), TakeOrigin::Partial);
        }
    }

    #[test]
    fn repeated_direct_google_phrases_match_only_this_attempt_and_response() {
        use crate::audio::wavio;
        for replace in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let project = root.path();
            let relative = google_path("model", "voice", "word", "soft", 1);
            let mut attempt = Attempt::cloud("google", "model", Some("voice"), "soft");
            for i in 0..2 {
                attempt.google_phrase(project, "model", "voice", "word", "soft", 1, |dir| {
                    let path = dir.join(&relative);
                    if i == 0 {
                        assert_ne!(dir, project);
                        fs::create_dir_all(path.parent().unwrap()).unwrap();
                        wavio::write_mono_f32(&path, &[0.25; 4800], super::super::SR)?;
                    } else {
                        assert_eq!(dir, project);
                        if replace {
                            wavio::write_mono_f32(&path, &[0.75; 4800], super::super::SR)?;
                        }
                    }
                    Ok((wavio::read_mono_f32(&path)?.0, None))
                }).unwrap();
            }
            let origin = attempt.finish(None, None, vec![(1.0, 8)], 1.0).unwrap();
            assert_eq!(matches!(origin, TakeOrigin::Rendered { .. }), !replace);
            let mut later = Attempt::cloud("google", "model", Some("voice"), "soft");
            later.google_phrase(project, "model", "voice", "word", "soft", 1, |dir| {
                Ok((wavio::read_mono_f32(&dir.join(relative))?.0, None))
            }).unwrap();
            assert_eq!(later.finish(None, None, vec![(1.0, 4)], 1.0).unwrap(), TakeOrigin::Partial);
        }
    }

    #[test]
    fn google_series_witnesses_only_fresh_audio_consumed_by_that_request() {
        use super::super::{prefetch_series, Scope, SR};
        use crate::audio::wavio;
        let root = tempfile::tempdir().unwrap();
        let (paths, book) = cloud_order_tests::fixture(root.path());
        let pid = sp::new_id();
        let project = paths.workspace.join(&pid);
        crate::speech::save(&paths.workspace, &pid, &book).unwrap();
        let block = book.blocks().next().unwrap();
        let ids = [block.id.clone()];
        let model = crate::integrations::google_tts::DEFAULT_MODEL;
        let wav = project.join(google_path(model, "Kore", "kitten", "calm", 1));
        let shared = project.clone();
        cloud_order_tests::PREFETCH.set(Some(Box::new(move |dir, voice, wants, written| {
            assert_eq!(dir, shared.as_path());
            assert_eq!(wants.len(), 1);
            let w = &wants[0];
            let path = dir.join(google_path(model, voice, &w.text, &w.style, w.n));
            assert!(!path.exists());
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            wavio::write_mono_f32(&path, &[0.25; 4800], SR)?;
            written(w, &[0.25; 4800]);
            // A replacement before prefetch returns must not become the witness.
            wavio::write_mono_f32(&path, &[0.9; 4800], SR)?;
            fs::write(dir.join("cloud/google-report.json"), "{}").unwrap();
            Ok(())
        })));
        let prefetch = || prefetch_series(&paths, &pid, &ids, &Scope::default(), 1, &|_| panic!(), None).unwrap();
        let series = prefetch();
        assert!(series.contains(&block.id));
        assert!(project.join("cloud/google-report.json").is_file());
        let render = || {
            let path = wav.clone();
            cloud_order_tests::PHRASE.set(Some(Box::new(move |_, _, _, _| {
                Ok((wavio::read_mono_f32(&path)?.0, None))
            })));
            cloud_request(&paths, &pid, &book, block, 1, None, || Ok(())).unwrap().2.origin.unwrap()
        };
        assert_eq!(render(), TakeOrigin::Partial);
        wavio::write_mono_f32(&wav, &[0.25; 4800], SR).unwrap();
        let TakeOrigin::Rendered { voice, direction_digest, rates, .. } = render() else { panic!("lost prefetch") };
        assert_eq!(voice, VoiceOrigin::Cloud { id: Some(digest("Kore")) });
        assert_eq!(direction_digest, Some(digest("calm")));
        assert_eq!(rates, [1.0]);
        let original = fs::read(&wav).unwrap();
        wavio::write_mono_f32(&wav, &[0.75; 4800], SR).unwrap();
        assert_eq!(render(), TakeOrigin::Partial);
        fs::write(&wav, original).unwrap();
        let mut mixed = Attempt::cloud("google", model, Some("Kore"), "calm");
        for text in ["other", "kitten"] {
            let other = project.join(google_path(model, "Kore", text, "calm", 1));
            if text == "other" {
                fs::copy(&wav, &other).unwrap();
            }
            mixed.google_phrase(&project, model, "Kore", text, "calm", 1, |_| {
                Ok((wavio::read_mono_f32(&other)?.0, None))
            }).unwrap();
        }
        assert_eq!(mixed.finish(None, None, vec![(1.0, 11)], 1.0).unwrap(), TakeOrigin::Partial);
        drop(series);
        assert_eq!(render(), TakeOrigin::Partial);
        cloud_order_tests::PREFETCH.set(Some(Box::new(move |dir, _, _, _| {
            assert_eq!(dir, project.as_path());
            Ok(())
        })));
        let _existing = prefetch();
        assert_eq!(render(), TakeOrigin::Partial);
    }

    #[test]
    fn google_pending_batch_keeps_its_live_journal_and_cannot_attest_to_a_fresh_order() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path();
        let cloud = project.join("cloud");
        fs::create_dir_all(cloud.join("google")).unwrap();
        let journal = cloud.join("google-batch.json");
        fs::write(&journal, b"pending").unwrap();
        let want = crate::app::google::Want { text: "text".into(), style: "soft".into(), n: 1 };
        let mut series = SynthesisSession::default();
        series.prefetch(project, "model", "voice", std::slice::from_ref(&want), |dir, written| {
            assert_eq!(dir, project);
            assert_eq!(fs::read(&journal).unwrap(), b"pending");
            let path = dir.join(google_path("model", "voice", "text", "soft", 1));
            crate::audio::wavio::write_mono_f32(&path, &[0.25; 4800], super::super::SR)?;
            written(&want, &[0.25; 4800]);
            Ok(())
        }).unwrap();
        let _scope = series.dispatched(Default::default());
        let mut attempt = Attempt::cloud("google", "model", Some("voice"), "soft");
        attempt.google_phrase(project, "model", "voice", "text", "soft", 1, |dir| {
            assert_eq!(dir, project);
            Ok((vec![0.25; 4800], None))
        }).unwrap();
        assert_eq!(attempt.finish(None, None, vec![(1.0, 4)], 1.0).unwrap(), TakeOrigin::Partial);
    }

    #[test]
    fn isolated_google_miss_keeps_failed_order_and_cannot_reuse_a_concurrent_fill() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path();
        let failed = Path::new("cloud").join("google-failed.json");
        fs::create_dir(project.join("cloud")).unwrap();
        let key = blake3::hash(b"model|Kore|word|soft|1").to_hex();
        let relative = Path::new("cloud").join("google").join(format!("{}.wav", &key[..20]));
        let errors = serde_json::to_vec(&std::collections::BTreeMap::from([(&key[..20], "failed")])).unwrap();
        fs::write(project.join(&failed), &errors).unwrap();
        let mut attempt = Attempt::cloud("google", "model", Some("Kore"), "soft");
        let result = attempt.google_phrase(project, "model", "Kore", "word", "soft", 1, |dir| {
            fs::write(project.join(&relative), b"other").unwrap();
            assert_ne!(dir, project);
            assert!(!dir.join(&relative).exists());
            assert_eq!(fs::read(dir.join(&failed)).unwrap(), errors);
            Err("failed".into())
        });
        assert_eq!(result.unwrap_err(), "failed");
        let order = google_order("model", "Kore", "word", "soft", 1);
        assert!(!project.join("cloud").join(format!(".direct-{}", order.to_hex())).exists());
        assert_eq!(fs::read(project.join(relative)).unwrap(), b"other");
    }

    #[test]
    fn google_unpriced_response_and_unwitnessed_cache_hit_have_distinct_origins() {
        use crate::audio::wavio;
        let root = tempfile::tempdir().unwrap();
        let (paths, mut book) = cloud_order_tests::fixture(root.path());
        let dir = paths.workspace.join("book/cloud/google");
        fs::create_dir_all(&dir).unwrap();
        let model = crate::integrations::google_tts::DEFAULT_MODEL;
        for style in ["soft", "quiet|soft"] {
            book.chapters[0].blocks[0].direction = style.into();
            let block = book.blocks().next().unwrap();
            let key = blake3::hash(format!("{model}|Kore|kitten|{style}|1").as_bytes()).to_hex();
            let wav = dir.join(format!("{}.wav", &key[..20]));
            let competing = wav.clone();
            cloud_order_tests::PHRASE.set(Some(Box::new(move |voice, text, direction, n| {
                assert_eq!((voice, text, direction, n), ("Kore", "kitten", style, 1));
                wavio::write_mono_f32(&competing, &[0.9; 4800], super::super::SR)?;
                Ok((vec![0.2; 4800], None))
            })));
            let render = || cloud_request(&paths, "book", &book, block, 1, None, || Ok(())).unwrap();
            let (_, _, fresh) = render();
            assert!(matches!(fresh.origin, Some(TakeOrigin::Rendered { .. })));
            assert_eq!(fresh.estimate, None);
            assert!((wavio::read_mono_f32(&wav).unwrap().0[100] - 0.2).abs() < 0.001);
            wavio::write_mono_f32(&wav, &[0.6; 4800], super::super::SR).unwrap();
            cloud_order_tests::PHRASE.set(Some(Box::new(move |_, _, _, _| {
                Ok((wavio::read_mono_f32(&wav)?.0, None))
            })));
            let (samples, _, hit) = render();
            assert!((samples[100] - 0.6).abs() < 0.001);
            assert_eq!(hit.estimate, None);
            assert_eq!(hit.origin, Some(TakeOrigin::Partial));
        }
    }

    #[test]
    fn google_ambiguous_cached_fields_disclaim_the_entire_attempt() {
        let root = tempfile::tempdir().unwrap();
        let (paths, mut book) = cloud_order_tests::fixture(root.path());
        book.chapters[0].blocks[0].direction = "quiet|soft".into();
        let project = paths.workspace.join("book");
        let dir = project.join("cloud/google");
        fs::create_dir_all(&dir).unwrap();
        for model in [crate::integrations::google_tts::DEFAULT_MODEL, "model"] {
            let key = blake3::hash(format!("{model}|Kore|kitten|quiet|soft|2").as_bytes()).to_hex();
            crate::audio::wavio::write_mono_f32(&dir.join(format!("{}.wav", &key[..20])), &[0.2; 4800], super::super::SR).unwrap();
        }
        cloud_order_tests::PHRASE.set(Some(Box::new(|voice, text, style, n| {
            let previous_key = "Kore|kitten|quiet|soft|2";
            assert_eq!(format!("{voice}|{text}|{style}|{n}"), previous_key);
            assert_eq!((text, style), ("kitten", "quiet|soft"));
            Ok((vec![0.2; 4800], None))
        })));
        let block = book.blocks().next().unwrap();
        let (_, _, take) = cloud_request(&paths, "book", &book, block, 2, None, || Ok(())).unwrap();
        assert_eq!(take.origin, Some(TakeOrigin::Partial));
        for parts in [
            ["model", "Kore", "kitten|quiet", "soft"],
            ["model|Kore", "kitten", "quiet", "soft"],
            ["model", "Kore|kitten", "quiet", "soft"],
        ] {
            let [model, voice, text, style] = parts;
            let mut attempt = Attempt::cloud("google", model, Some(voice), style);
            attempt.google_phrase(&project, model, voice, text, style, 2, |dir| {
                assert_eq!(dir, project.as_path());
                Ok((vec![0.2], None))
            }).unwrap();
            cloud_order_tests::PHRASE.set(Some(Box::new(|_, _, _, _| Ok((vec![0.2], None)))));
            attempt.google_phrase(&project, model, voice, "another", "clear", 2, |_| panic!()).unwrap();
            assert_eq!(attempt.finish(None, None, vec![(1.0, 2)], 1.0).unwrap(), TakeOrigin::Partial);
        }
    }

    #[test]
    fn saved_tempo_runs_distinguish_boundaries_without_retaining_text() {
        let render = |first: &str, second: &str| {
            let mut sent = RequestWords::default();
            sent.sent(first, 1.0);
            sent.sent(second, 1.2);
            sent.sent("!", 1.2);
            let origin = Attempt::cloud("google", "model", Some("voice"), "")
                .finish(None, None, sent.rates, 1.0).unwrap();
            serde_json::to_value(origin).unwrap()
        };
        let early = render("One", "two three");
        let late = render("One two", "three");
        assert_eq!(early["rates"], late["rates"]);
        assert_eq!(early["rate_chars"], json!([3, 10]));
        assert_eq!(late["rate_chars"], json!([7, 6]));
        assert_eq!(render("Я", "\u{10400}")["rate_chars"], json!([1, 2]));
        assert!(!early.to_string().contains("three"));
        let mut legacy = early;
        legacy.as_object_mut().unwrap().remove("rate_chars");
        let restored: TakeOrigin = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(restored).unwrap(), legacy);
    }

    #[test]
    fn cloud_records_the_resolved_request_not_the_cast_or_form() {
        let root = tempfile::tempdir().unwrap();
        let (paths, mut book) = cloud_order_tests::fixture(root.path());
        book.settings.cloud_values.insert("token".into(), json!("PRIVATE_TOKEN"));
        let block = book.blocks().next().unwrap();
        cloud_order_tests::PHRASE.set(Some(Box::new(|voice, text, style, n| {
            assert_eq!((voice, text, style, n), ("Kore", "kitten", "calm", 2));
            Ok((vec![0.2; 4800], None))
        })));
        let (_, _, take) = cloud_request(&paths, "book", &book, block, 2, None, || Ok(())).unwrap();
        let saved = serde_json::to_value(take.origin.unwrap()).unwrap();
        assert_eq!(saved["app_version"], crate::app::service::app_version());
        assert_eq!(saved["engine"], "google");
        assert_eq!(saved["model"], crate::integrations::google_tts::DEFAULT_MODEL);
        assert_eq!(saved["weights"]["status"], "not_applicable");
        assert_eq!(saved["voice"], json!({"kind":"cloud", "id":digest("Kore")}));
        assert_eq!(saved["direction_digest"], digest("calm"));
        assert_eq!(saved["rate_chars"], json!([6]));
        assert_eq!(take.spoken_lang.as_deref(), Some("en"));
        assert!(saved["language"].is_null());
        for provider in ["google", "openrouter"] {
            let mut direct = Attempt::cloud(provider, "model", Some("voice"), "calm");
            direct.catalog_controls(json!({"language":"ru"}).as_object().unwrap());
            assert!(direct.language.is_none());
        }
        assert!(!["Kore", "Anna", "PRIVATE", "kitten"].iter().any(|s| saved.to_string().contains(*s)));
        let other = Attempt::cloud("fal", "https://PRIVATE_MODEL", None, "PRIVATE_STYLE")
            .finish(None, None, vec![(1.0, 1)], 1.0).unwrap();
        assert!(!serde_json::to_string(&other).unwrap().contains("PRIVATE"));
        assert!(matches!(other, TakeOrigin::Rendered {
            voice: VoiceOrigin::Cloud { id: None }, direction_digest: None, language: None, ..
        }));
    }

    #[test]
    fn historical_cloud_model_survives_without_a_catalogue_entry() {
        let root = tempfile::tempdir().unwrap();
        let (paths, mut book) = cloud_order_tests::fixture(root.path());
        let pid = sp::new_id();
        let retired = "legacy-studio/reader-v1.2";
        assert!(crate::integrations::cloud_voices::list(retired).is_none());
        let origin = Attempt::new("openrouter", retired.into(), WeightOrigin::NotApplicable,
            VoiceOrigin::Cloud { id: Some(digest("voice")) }, "fr", None)
            .finish(None, None, vec![(1.0, 1)], 1.0).unwrap();
        book.chapters[0].blocks[0].takes.push(sp::Take {
            n: 1, file: "old.flac".into(), origin: Some(origin.clone()), ..Default::default()
        });
        for _ in 0..2 {
            crate::speech::save(&paths.workspace, &pid, &book).unwrap();
            book = crate::speech::load(&paths.workspace, &pid).unwrap();
            assert_eq!(book.chapters[0].blocks[0].takes[0].origin.as_ref(), Some(&origin));
        }
        for unsafe_id in ["../file", "D:/private", "https://private", "model?key=token", "a/b/c"] {
            assert!(!TakeOrigin::cloud_model_id(unsafe_id));
        }
    }

    #[test]
    fn catalog_speaker_is_an_opaque_request_identity_not_the_cast() {
        for provider in ["fal", "runware"] {
            let render = |speaker: &str| {
                let mut attempt = Attempt::cloud(provider, "model", None, "");
                attempt.catalog_controls(json!({"speaker":speaker}).as_object().unwrap());
                let saved = attempt.finish(None, None, vec![(1.0, 1)], 1.0).unwrap();
                assert!(!serde_json::to_string(&saved).unwrap().contains("PRIVATE"));
                serde_json::to_value(saved).unwrap()["voice"]["id"].clone()
            };
            assert_eq!(render("PRIVATE_A"), digest("PRIVATE_A"));
            assert_ne!(render("PRIVATE_A"), render("PRIVATE_B"));
            let mut conflict = Attempt::cloud(provider, "model", Some("different"), "");
            conflict.catalog_controls(json!({"speaker":"PRIVATE_A"}).as_object().unwrap());
            assert_eq!(conflict.voice, VoiceOrigin::Cloud { id: None });
        }
    }

    #[test]
    fn catalog_render_keeps_only_orders_submitted_for_every_phrase() {
        let root = tempfile::tempdir().unwrap();
        let (paths, mut book) = cloud_order_tests::fixture(root.path());
        book.settings.cloud_model = "catalog".into();
        book.settings.cloud_values.insert("voice_id".into(), json!("speaker"));
        book.settings.cloud_values.insert("speed".into(), json!(1.1));
        for provider in ["fal", "runware"] {
            book.settings.engine = provider.into();
            let block = book.blocks().next().unwrap();
            for (first, second) in [(true, true), (true, false), (false, true), (false, false)] {
                cloud_order_tests::CATALOG.set(Some(Box::new(move |engine, text| {
                    assert_eq!(engine, provider);
                    assert_eq!(text.trim(), "One");
                    cloud_order_tests::CATALOG.set(Some(Box::new(move |engine, text| {
                        assert_eq!(engine, provider);
                        assert_eq!(text.trim(), "Two");
                        Ok((vec![0.2; 4800], second, Some(0.3), None))
                    })));
                    Ok((vec![0.1; 4800], first, None, Some(0.2)))
                })));
                let (_, _, take) = cloud_request(&paths, "book", &book, block, 1,
                    Some("One [pause 1s] Two"), || Ok(())).unwrap();
                assert!(cloud_order_tests::CATALOG.take().is_none());
                assert_eq!((take.cost, take.estimate), (Some(0.3), Some(0.2)));
                if first && second {
                    let Some(TakeOrigin::Rendered { engine, voice, engine_speed, .. }) = take.origin else {
                        panic!("missing fresh catalogue origin")
                    };
                    assert_eq!(engine, provider);
                    assert_eq!(voice, VoiceOrigin::Cloud { id: Some(digest("speaker")) });
                    assert_eq!(engine_speed, Some(1.1));
                } else {
                    assert_eq!(take.origin, Some(TakeOrigin::Partial));
                }
            }
        }
    }

    #[test]
    fn catalog_controls_are_allowlisted_and_any_resumed_piece_disclaims_the_take() {
        let root = tempfile::tempdir().unwrap();
        let handle = root.path().join("block-1-0.json");
        for provider in ["fal", "runware"] {
            for (controls, expected) in [
                (json!({"language":"fr"}), Some("fr")),
                (json!({"languageCode":"fr_ca"}), Some("fr-CA")),
                (json!({"language":"fr","lang":"en"}), None),
                (json!({"language_code":"PRIVATE_TOKEN"}), None),
                (json!({}), None),
            ] {
                let mut attempt = Attempt::cloud(provider, "new", Some("voice"), "ignored");
                attempt.catalog_controls(controls.as_object().unwrap());
                let rendered = attempt.finish(None, None, vec![(1.0, 1)], 1.0).unwrap();
                let TakeOrigin::Rendered { language, .. } = rendered else { panic!("not rendered") };
                assert_eq!(language.as_deref(), expected);
            }
            let render = |speed: f64, style: &str, token: &str| {
                let mut attempt = Attempt::cloud(provider, "new", Some("new-voice"), "ignored");
                let values = json!({"speed":speed, "style":style, "token":token, "other":token});
                attempt.catalog_controls(values.as_object().unwrap());
                // The simulated transport decides at dispatch, not at form lookup.
                let submitted = match fs::read(&handle) {
                    Ok(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes).is_err(),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
                    Err(e) => panic!("{e}"),
                };
                attempt.catalog_submission(Some(submitted));
                attempt.catalog_submission(Some(true));
                attempt.finish(None, None, vec![(1.0, 1)], 1.0).unwrap()
            };
            let first = render(1.1, "PRIVATE_STYLE", "PRIVATE_TOKEN");
            assert_eq!(first, render(1.1, "PRIVATE_STYLE", "changed"));
            assert_ne!(first, render(1.1, "other", "PRIVATE_TOKEN"));
            assert_ne!(first, render(1.3, "PRIVATE_STYLE", "PRIVATE_TOKEN"));
            let safe = serde_json::to_value(first).unwrap();
            assert_eq!(safe["engine_speed"], 1.1);
            assert!(!safe.to_string().contains("PRIVATE"));
            fs::write(&handle, b"malformed").unwrap();
            assert_eq!(serde_json::to_value(render(1.1, "PRIVATE_STYLE", "PRIVATE_TOKEN")).unwrap(), safe);
            fs::write(&handle, br#"{"job":"old-model-and-voice"}"#).unwrap();
            assert_eq!(render(1.1, "PRIVATE_STYLE", "PRIVATE_TOKEN"), TakeOrigin::Partial);
            let mut unknown = Attempt::cloud(provider, "new", Some("voice"), "");
            unknown.catalog_submission(None);
            unknown.catalog_submission(Some(true));
            assert_eq!(unknown.finish(None, None, vec![(1.0, 1)], 1.0).unwrap(), TakeOrigin::Partial);
            fs::remove_file(&handle).unwrap();
        }
    }

    #[test]
    fn portable_vote_preserves_selection_but_not_local_origin_authority() {
        use crate::speech::package;
        let root = tempfile::tempdir().unwrap();
        let (paths, _) = cloud_order_tests::fixture(root.path());
        let pid = sp::new_id();
        let mut book = sp::from_text("Book", "Hello.", "Reader");
        book.settings.engine = supertonic::ENGINE.into();
        book.settings.one_voice = true;
        book.settings.auto_stress = false;
        book.settings.voice = Some("F1".into());
        let dir = super::super::takes_dir(&paths, &pid);
        fs::create_dir_all(&dir).unwrap();
        let mut sides = Vec::new();
        for (index, name) in ["F1", "F2"].into_iter().enumerate() {
            let n = index as u32 + 1;
            let side = sp::AbSide { engine: supertonic::ENGINE.into(), voice: Some(name.into()), take: n, model_profile: None };
            let mut render = book.clone();
            render.settings.voice.clone_from(&side.voice);
            let block = &book.chapters[0].blocks[0];
            let mut take = sp::Take {
                n, source: "ab".into(), file: format!("side-{n}.flac"), bytes: 3, duration: 0.2,
                engine: supertonic::ENGINE.into(), voice: name.into(), text: block.text.clone(),
                key: block_key(&paths, &render, block).unwrap(), origin: Some(TakeOrigin::Partial),
                ..Default::default()
            };
            take.comparison = Some(sp::Comparison::rendered("pair", index, &side, &book, block, &take, None));
            fs::write(dir.join(&take.file), b"abc").unwrap();
            book.chapters[0].blocks[0].takes.push(take);
            sides.push(side);
        }
        let block = &mut book.chapters[0].blocks[0];
        block.engine = Some(sides[1].engine.clone());
        block.voice.clone_from(&sides[1].voice);
        block.active = Some(2);
        block.ab.push(sp::AbVote { sides, picked: Some(1) });
        crate::speech::save(&paths.workspace, &pid, &book).unwrap();
        let local = crate::speech::load(&paths.workspace, &pid).unwrap();
        assert!(local.chapters[0].blocks[0].takes.iter().all(|take| take.origin == Some(TakeOrigin::Partial)));
        let mut renamed = local.clone();
        assert!(!renamed.rename_voice("F2", "F3"));
        assert_eq!(renamed, local);
        let mut implicit = local.clone();
        implicit.settings.engine = "higgs".into();
        implicit.settings.voice = None;
        let b = &mut implicit.chapters[0].blocks[0];
        b.active = None;
        b.voice = None;
        b.ab[0].picked = Some(0);
        b.ab[0].sides[0].voice = None;
        let b = &implicit.chapters[0].blocks[0];
        let mut view = None;
        let (probe, mut keys, _) = super::super::comparison_input(&paths, &implicit, b,
            &block_key(&paths, &implicit, b).unwrap(), &b.ab[0].sides[0], &mut view).unwrap();
        assert_eq!(keys.project.voice_of(&probe), None);
        let base_key = keys.key(&probe, None);
        drop(keys);
        let choice = sp::Comparison::rendered("pair", 0, &b.ab[0].sides[0], &implicit, b, &b.takes[0], None);
        let b = &mut implicit.chapters[0].blocks[0];
        b.takes[0].comparison = Some(choice);
        b.takes[0].key = base_key;
        b.active = Some(1);
        let b = &implicit.chapters[0].blocks[0];
        assert_eq!(b.takes[0].voice, "F1");
        assert_eq!(implicit.engine_of(b), supertonic::ENGINE);
        assert_eq!(implicit.voice_of(b), None);
        assert_eq!(sp::status_for(&implicit, b, &block_key(&paths, &implicit, b).unwrap()), "ready");
        assert!(super::super::export_check(&paths, &pid, &implicit).is_empty());
        let (file, _) = package::pack(&paths, &pid, true).unwrap();
        let bytes = fs::read(paths.workspace.join(&pid).join("exports").join(file)).unwrap();
        let (copy, _) = package::unpack(&paths, &bytes).unwrap();
        let imported = crate::speech::load(&paths.workspace, &copy).unwrap();
        let b = &imported.chapters[0].blocks[0];
        assert_eq!(imported.voice_of(b).as_deref(), Some("F2"));
        assert_eq!(sp::status_for(&imported, b, &block_key(&paths, &imported, b).unwrap()), "ready");
        assert!(!sp::active_approved(b));
        assert_eq!(b.takes[1].origin, Some(TakeOrigin::Unverified { claim: None }));
        assert_eq!(b.takes[0].origin, Some(TakeOrigin::Unverified { claim: None }));
        let mut put = api::parse_put(json!(local)).unwrap();
        sp::reset_moved_checks(&mut put, &imported);
        assert_eq!(put.chapters[0].blocks[0].takes[1].origin, b.takes[1].origin);

        // Neither side names the project's default: a package collision
        // changes only that default and must not re-cast the winner.
        book.settings.engine = "higgs".into();
        book.settings.voice = Some("Default".into());
        fs::create_dir_all(&paths.voices_dir).unwrap();
        fs::write(paths.voices_dir.join("Default.wav"), b"original").unwrap();
        for index in 0..2 {
            let block = &book.chapters[0].blocks[0];
            let choice = sp::Comparison::rendered("pair", index, &block.ab[0].sides[index], &book, block,
                &block.takes[index], None);
            book.chapters[0].blocks[0].takes[index].comparison = Some(choice);
        }
        crate::speech::save(&paths.workspace, &pid, &book).unwrap();
        let (file, _) = package::pack(&paths, &pid, true).unwrap();
        let bytes = fs::read(paths.workspace.join(&pid).join("exports").join(file)).unwrap();
        let dest = tempfile::tempdir().unwrap();
        let (target, _) = cloud_order_tests::fixture(dest.path());
        fs::create_dir_all(&target.voices_dir).unwrap();
        fs::write(target.voices_dir.join("Default.wav"), b"local").unwrap();
        let (copy, _) = package::unpack(&target, &bytes).unwrap();
        let imported = crate::speech::load(&target.workspace, &copy).unwrap();
        let b = &imported.chapters[0].blocks[0];
        assert_eq!(imported.settings.voice.as_deref(), Some("Default 2"));
        assert_eq!(imported.engine_of(b), supertonic::ENGINE);
        assert_eq!(imported.voice_of(b).as_deref(), Some("F2"));
        assert_eq!(sp::status_for(&imported, b, &block_key(&target, &imported, b).unwrap()), "ready");
        assert_eq!(b.takes[1].origin, Some(TakeOrigin::Unverified { claim: None }));

        book.settings.voice = Some("F2".into());
        fs::write(paths.voices_dir.join("F2.wav"), b"original").unwrap();
        for index in 0..2 {
            let block = &book.chapters[0].blocks[0];
            let choice = sp::Comparison::rendered("explicit", index, &block.ab[0].sides[index], &book, block,
                &block.takes[index], None);
            book.chapters[0].blocks[0].takes[index].comparison = Some(choice);
        }
        crate::speech::save(&paths.workspace, &pid, &book).unwrap();
        let (file, _) = package::pack(&paths, &pid, true).unwrap();
        let bytes = fs::read(paths.workspace.join(&pid).join("exports").join(file)).unwrap();
        let collision = tempfile::tempdir().unwrap();
        let (other, _) = cloud_order_tests::fixture(collision.path());
        fs::create_dir_all(&other.voices_dir).unwrap();
        fs::write(other.voices_dir.join("F2.wav"), b"local").unwrap();
        let (copy, _) = package::unpack(&other, &bytes).unwrap();
        let imported = crate::speech::load(&other.workspace, &copy).unwrap();
        let b = &imported.chapters[0].blocks[0];
        assert_eq!(imported.settings.voice.as_deref(), Some("F2 2"));
        assert_eq!(imported.engine_of(b), supertonic::ENGINE);
        assert_eq!(imported.voice_of(b).as_deref(), Some("F2"));
        assert_eq!(sp::status_for(&imported, b, &block_key(&other, &imported, b).unwrap()), "ready");
        let b = &mut book.chapters[0].blocks[0];
        b.voice = Some("Hidden".into());
        b.ab[0].sides[1].voice = None;
        fs::write(paths.voices_dir.join("Hidden.wav"), b"original").unwrap();
        for index in 0..2 {
            let block = &book.chapters[0].blocks[0];
            let choice = sp::Comparison::rendered("implicit", index, &block.ab[0].sides[index], &book, block,
                &block.takes[index], None);
            book.chapters[0].blocks[0].takes[index].comparison = Some(choice);
        }
        crate::speech::save(&paths.workspace, &pid, &book).unwrap();
        let (file, _) = package::pack(&paths, &pid, true).unwrap();
        let bytes = fs::read(paths.workspace.join(&pid).join("exports").join(file)).unwrap();
        fs::write(target.voices_dir.join("Hidden.wav"), b"local").unwrap();
        let (copy, _) = package::unpack(&target, &bytes).unwrap();
        let imported = crate::speech::load(&target.workspace, &copy).unwrap();
        let b = &imported.chapters[0].blocks[0];
        assert_eq!(b.voice.as_deref(), Some("Hidden 2"));
        assert_eq!(imported.engine_of(b), supertonic::ENGINE);
        assert_eq!(imported.voice_of(b).as_deref(), Some("F2"));
        assert_eq!(sp::status_for(&imported, b, &block_key(&target, &imported, b).unwrap()), "ready");
        let mut renamed = imported.clone();
        assert!(renamed.rename_voice("F2", "Reader"));
        assert_eq!(renamed.settings.voice.as_deref(), Some("Reader"));
        let b = &renamed.chapters[0].blocks[0];
        assert_eq!(renamed.engine_of(b), supertonic::ENGINE);
        assert_eq!(renamed.voice_of(b).as_deref(), Some("F2"));
        assert_eq!(sp::status_for(&renamed, b, &block_key(&target, &renamed, b).unwrap()), "ready");
    }

    #[test]
    fn remapped_default_does_not_recast_an_implicit_own_reference_winner() {
        remapped_reference_winner(false);
    }

    #[test]
    fn remapped_default_preserves_an_implicit_continuation_winner() {
        remapped_reference_winner(true);
    }

    fn remapped_reference_winner(continuation: bool) {
        use crate::speech::package;
        let root = tempfile::tempdir().unwrap();
        let (paths, _) = cloud_order_tests::fixture(root.path());
        let pid = sp::new_id();
        fs::create_dir_all(&paths.voices_dir).unwrap();
        fs::write(paths.voices_dir.join("Reader.wav"), b"original").unwrap();
        let project_dir = paths.workspace.join(&pid);
        fs::create_dir_all(project_dir.join("refs")).unwrap();
        fs::create_dir_all(project_dir.join("takes")).unwrap();
        fs::write(project_dir.join("refs/own.wav"), b"own").unwrap();
        let mut book = sp::from_text("Book", "Hello.", "N");
        book.settings.engine = if continuation { audio8::ENGINE } else { "higgs" }.into();
        book.settings.one_voice = true;
        book.settings.continuation = continuation;
        book.settings.auto_stress = false;
        book.settings.voice = Some("Reader".into());
        if continuation {
            fs::write(project_dir.join("takes/first.flac"), b"abc").unwrap();
            book.chapters[0].blocks.insert(0, sp::Block {
                id: "first".into(), text: "First.".into(), active: Some(1),
                takes: vec![sp::Take {
                    n: 1, file: "first.flac".into(), duration: 1.0, bytes: 3, voice: "Reader".into(),
                    engine: audio8::ENGINE.into(), text: "First.".into(), ..Default::default()
                }], ..Default::default()
            });
        } else {
            book.chapters[0].blocks[0].own_ref = Some(sp::OwnRef {
                file: "own.wav".into(), text: "Own.".into(), whole: true,
            });
        }
        let row = usize::from(continuation);
        let winner = if continuation { "higgs" } else { audio8::ENGINE };
        let sides = vec![
            sp::AbSide { engine: winner.into(), voice: None, take: 1, model_profile: None },
            sp::AbSide { engine: supertonic::ENGINE.into(), voice: Some("F1".into()), take: 2, model_profile: None },
        ];
        for (index, side) in sides.iter().enumerate() {
            let block = &book.chapters[0].blocks[row];
            let original = block_key(&paths, &book, block).unwrap();
            let mut view = None;
            let (probe, mut keys, _) = super::super::comparison_input(&paths, &book, block, &original, side, &mut view).unwrap();
            let mut take = sp::Take {
                n: side.take, source: "ab".into(), file: format!("side-{index}.flac"), bytes: 3, duration: 0.2,
                engine: side.engine.clone(), voice: [if continuation { "Reader" } else { "ref:own.wav" }, "F1"][index].into(), text: block.text.clone(),
                key: keys.key(&probe, None), ..Default::default()
            };
            drop(keys);
            take.comparison = Some(sp::Comparison::rendered("pair", index, side, &book, block, &take, None));
            fs::write(project_dir.join("takes").join(&take.file), b"abc").unwrap();
            book.chapters[0].blocks[row].takes.push(take);
        }
        let b = &mut book.chapters[0].blocks[row];
        b.active = Some(1);
        b.engine = Some(sides[0].engine.clone());
        b.ab.push(sp::AbVote { sides, picked: Some(0) });
        crate::speech::save(&paths.workspace, &pid, &book).unwrap();
        let (file, _) = package::pack(&paths, &pid, true).unwrap();
        let bytes = fs::read(project_dir.join("exports").join(file)).unwrap();
        let dest = tempfile::tempdir().unwrap();
        let (target, _) = cloud_order_tests::fixture(dest.path());
        fs::create_dir_all(&target.voices_dir).unwrap();
        fs::write(target.voices_dir.join("Reader.wav"), b"local").unwrap();
        let (copy, _) = package::unpack(&target, &bytes).unwrap();
        let imported = crate::speech::load(&target.workspace, &copy).unwrap();
        let b = &imported.chapters[0].blocks[row];
        assert_eq!(imported.settings.voice.as_deref(), Some("Reader 2"));
        assert_eq!(imported.engine_of(b), winner);
        if continuation {
            assert_eq!(sp::continuation_source(&imported, b).unwrap().1.file, "first.flac");
        }
        assert!(!sp::comparison_replaces_reference(&imported, b));
        assert_eq!(sp::status_for(&imported, b, &block_key(&target, &imported, b).unwrap()), "ready");
    }

    #[test]
    fn implicit_comparison_and_its_key_skip_an_earlier_different_winner() {
        let root = tempfile::tempdir().unwrap();
        let (paths, _) = cloud_order_tests::fixture(root.path());
        let mut book = sp::from_lines("Book", "First.\nWinner.\nTarget.", "N");
        book.settings.engine = supertonic::ENGINE.into();
        book.settings.one_voice = true;
        book.settings.continuation = true;
        book.settings.auto_stress = false;
        book.settings.voice = Some("F1".into());
        let first = &mut book.chapters[0].blocks[0];
        first.active = Some(1);
        first.takes.push(sp::Take { n: 1, file: "first.flac".into(), duration: 1.0, ..Default::default() });
        let mut sides = Vec::new();
        for (index, name) in ["F1", "F2"].into_iter().enumerate() {
            let n = index as u32 + 1;
            let side = sp::AbSide { engine: supertonic::ENGINE.into(), voice: Some(name.into()), take: n, model_profile: None };
            let mut take = sp::Take { n, source: "ab".into(), file: format!("side-{n}.flac"),
                duration: 1.0, voice: name.into(), ..Default::default() };
            take.comparison = Some(sp::Comparison::rendered("pair", index, &side, &book,
                &book.chapters[0].blocks[1], &take, None));
            book.chapters[0].blocks[1].takes.push(take);
            sides.push(side);
        }
        let winner = &mut book.chapters[0].blocks[1];
        winner.active = Some(2);
        winner.engine = Some(sides[1].engine.clone());
        winner.voice.clone_from(&sides[1].voice);
        winner.ab.push(sp::AbVote { sides, picked: Some(1) });
        let target = &book.chapters[0].blocks[2];
        let key = block_key(&paths, &book, target).unwrap();
        let side = sp::AbSide { engine: "higgs".into(), ..Default::default() };
        let mut view = None;
        let (probe, batch, _) = super::super::comparison_input(&paths, &book, target, &key, &side, &mut view).unwrap();
        assert_eq!(batch.sources[probe.id.as_str()].1.file, "first.flac");
        assert_eq!(sp::continuation_source(batch.project, &probe).unwrap().1.file, "first.flac");
    }

    #[test]
    fn package_claims_cannot_become_local_evidence_on_save_or_put() {
        use crate::speech::package;
        let root = tempfile::tempdir().unwrap();
        let (paths, _) = cloud_order_tests::fixture(root.path());
        let pid = sp::new_id();
        let mut book = sp::from_text("Book", "Hello.", "Reader");
        let origin = Attempt::local(&paths.models_root, "higgs", "higgs:q8_0", VoiceOrigin::NoReference, "en", None)
            .unwrap().finish(None, None, vec![(1.0, 1)], 1.0).unwrap();
        let b = &mut book.chapters[0].blocks[0];
        b.active = Some(1);
        b.takes.push(sp::Take {
            n: 1, file: "saved.flac".into(), engine: "higgs:q8_0".into(), text: b.text.clone(),
            source: "synth".into(), bytes: 3, origin: Some(origin.clone()), ..Default::default()
        });
        let mut forged = serde_json::to_value(&b.takes[0]).unwrap();
        for (field, value) in [
            ("model", json!("C:/PRIVATE_PATH")),
            ("engine", json!("PRIVATE_TOKEN")),
            ("voice", json!({"kind":"preset","id":"PRIVATE_VOICE"})),
            ("manifest_revisions", json!(["PRIVATE_REVISION"])),
            ("weights", json!({"status":"verified","files":[{"sha256":"a".repeat(64)}]})),
            ("weights", json!({"status":"verified","sha256":["PRIVATE_CHECKSUM"]})),
        ] {
            forged["origin"] = json!(origin);
            forged["origin"][field] = value;
            let take: sp::Take = serde_json::from_value(forged.clone()).unwrap();
            assert_eq!(take.origin, Some(TakeOrigin::Unverified { claim: None }), "{field}");
            assert_eq!(serde_json::to_value(take).unwrap()["origin"], json!({"status":"unverified"}));
        }
        crate::speech::save(&paths.workspace, &pid, &book).unwrap();
        let dir = super::super::takes_dir(&paths, &pid);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("saved.flac"), b"abc").unwrap();
        let local = crate::speech::load(&paths.workspace, &pid).unwrap();
        assert_eq!(local.chapters[0].blocks[0].takes[0].origin.as_ref(), Some(&origin));
        let (file, _) = package::pack(&paths, &pid, true).unwrap();
        let bytes = fs::read(paths.workspace.join(&pid).join("exports").join(file)).unwrap();
        let (copy, _) = package::unpack(&paths, &bytes).unwrap();
        let imported = crate::speech::load(&paths.workspace, &copy).unwrap();
        let take = &imported.chapters[0].blocks[0].takes[0];
        assert_eq!(take.origin, Some(TakeOrigin::Unverified { claim: None }));
        let mut put = api::parse_put(serde_json::to_value(&local).unwrap()).unwrap();
        sp::reset_moved_checks(&mut put, &imported);
        assert_eq!(put.chapters[0].blocks[0].takes[0].origin, take.origin);
    }

    #[test]
    fn comparison_sides_and_two_retries_keep_the_winning_tempo() {
        use super::super::{synth_local_using, Fitted, SR};
        use crate::engines::tts_host;
        let root = tempfile::tempdir().unwrap();
        let (paths, _) = cloud_order_tests::fixture(root.path());
        let mut book = sp::from_text("Book", "Привіт світе.", "Reader");
        book.settings.auto_stress = false;
        book.settings.lang = "auto".into();
        book.settings.params.speed = 1.0;
        let pid = sp::new_id();
        crate::speech::save(&paths.workspace, &pid, &book).unwrap();
        let block = book.blocks().next().unwrap();
        let key = block_key(&paths, &book, block).unwrap();
        for (n, accept) in [(1, true), (2, false)] {
            let side = sp::AbSide { engine: supertonic::ENGINE.into(), voice: Some("F1".into()), take: 0, model_profile: None };
            let (mut copy, mut batch) = comparison_side(&paths, &book, block, &key, &side).unwrap();
            let active = copy.active.take();
            let (side_key, snapshot) = batch.attempt_key(&copy);
            let snapshot = snapshot.unwrap().expect("fixed Supertonic snapshot");
            snapshot.verify(supertonic::ENGINE, Some("F1".into()), &snapshot.tag()).unwrap();
            copy.active = active;
            let mut speeds = Vec::new();
            let (samples, _, mut take, recording) = synth_local_using(
                &paths, &pid, &book, &copy, n, &[], Some(&copy.text), Some(&snapshot),
                |preset| {
                    assert_eq!(preset, Some("F1"));
                    Ok(())
                },
                |_, _| panic!("preset has no reference"),
                |_, req, _| {
                    assert_eq!(req.lang, "");
                    speeds.push(req.params.speed);
                    let seed = speeds.len() as u64;
                    Ok(tts_host::Synth {
                        samples: vec![0.2; seed as usize * 4800], sr: SR as i32, seed,
                        temperature: req.params.temperature, defects: Vec::new(), seconds: 0.1, flawed: None,
                        reference_digest: None,
                    })
                },
                |_, preset| {
                    assert_eq!(preset, Some("F1"));
                    Ok(snapshot.tag())
                },
                |samples| {
                    let first = samples.len() == 4800;
                    let needed = if first { 1.5 } else if accept { 1.0 } else { 1.8 };
                    Ok(Fitted { samples, needed, stretch: if needed > 1.0 { 1.25 } else { 1.0 }, lead: 0.0, over: needed > 1.25 })
                },
            ).unwrap();
            assert!(recording.is_none());
            assert_eq!(speeds, [1.0, 1.2]);
            assert_eq!(take.retried, ["fit"]);
            assert_eq!(samples.len(), if accept { 9600 } else { 4800 });
            take.file = format!("try-{n}.wav");
            take.key = side_key;
            take.source = "ab".into();
            let dir = super::super::takes_dir(&paths, &pid);
            fs::create_dir_all(&dir).unwrap();
            crate::audio::wavio::write_mono_f32(&dir.join(&take.file), &samples, SR).unwrap();
            crate::speech::edit(&paths.workspace, &pid, |p| p.chapters[0].blocks[0].takes.push(take)).unwrap();
            let saved = crate::speech::load(&paths.workspace, &pid).unwrap();
            let saved = &saved.chapters[0].blocks[0].takes[n as usize - 1];
            assert_eq!(saved.seed, if accept { 2 } else { 1 });
            assert_eq!(saved.spoken_lang.as_deref(), Some("ru"));
            let origin = serde_json::to_value(&saved.origin).unwrap();
            assert_eq!(origin["engine"], supertonic::ENGINE);
            assert_eq!(origin["voice"]["kind"], "preset");
            assert_eq!(origin["language"], "na");
            assert_eq!(origin["engine_speed"], if accept { 1.2 } else { 1.0 });
            assert_eq!(origin["fit_stretch"], if accept { 1.0 } else { 1.25 });
            assert_eq!(origin["rates"], json!([1.0]));
            assert_eq!(origin["rate_chars"].as_array().unwrap().len(), 1);
        }
        let other = sp::AbSide { engine: qwen_tts::ENGINE.into(), voice: Some(qwen_tts::SPEAKERS[0].0.into()), take: 0, model_profile: None };
        let (copy, _) = comparison_side(&paths, &book, block, &key, &other).unwrap();
        let own = book.engine_of(&copy);
        let voice = local_voice(book.voice_of(&copy).as_deref(), None, None, false).unwrap();
        let attempt = Attempt::local(&paths.models_root, own, &engine_tag(&paths, &book, own), voice, "", None).unwrap();
        let mut sent = RequestWords::default();
        sent.sent("one", 1.0);
        sent.sent("two", 1.2);
        let other = serde_json::to_value(attempt.finish(None, None, sent.rates, 1.0).unwrap()).unwrap();
        assert_eq!(other["engine"], qwen_tts::ENGINE);
        assert!(other["language"].is_null());
        assert_eq!(other["rates"], json!([1.0, 1.2]));
        assert_eq!(other["rate_chars"], json!([3, 3]));
        assert_eq!(block_key(&paths, &book, block).unwrap(), key);
    }

    #[test]
    fn put_cannot_rewrite_erase_or_transfer_origin_and_trim_keeps_it() {
        let root = tempfile::tempdir().unwrap();
        let (paths, mut book) = cloud_order_tests::fixture(root.path());
        let key = block_key(&paths, &book, &book.chapters[0].blocks[0]).unwrap();
        let block = &mut book.chapters[0].blocks[0];
        let origin = Attempt::cloud("google", "model", Some("voice"), "calm")
            .finish(None, None, vec![(1.0, 1)], 1.0).unwrap();
        block.takes.push(sp::Take {
            n: 1, file: "one.flac".into(), key: key.clone(), source: "cloud".into(), created: 123, bytes: 100,
            duration: 1.0, text: block.text.clone(), spoken_text: Some("kitten".into()), spoken_lang: Some("en".into()),
            origin: Some(origin.clone()), qc: Some(Default::default()), ..Default::default()
        });
        block.active = Some(1);
        block.review = "approved".into();
        block.approved_take = Some(1);
        let legacy: sp::Take = serde_json::from_value(json!({"n":2,"file":"old.flac"})).unwrap();
        assert!(serde_json::to_value(&legacy).unwrap().get("origin").is_none());
        block.takes.push(legacy);
        let put = |change: &str| {
            let mut body = serde_json::to_value(&book).unwrap();
            let takes = body["chapters"][0]["blocks"][0]["takes"].as_array_mut().unwrap();
            takes[1]["origin"] = json!(origin);
            takes.push(json!({"n":3,"file":"new.flac","origin":origin}));
            takes[0]["origin"] = json!({"status":"invented","token":"PRIVATE"});
            match change {
                "remove" => { takes[0].as_object_mut().unwrap().remove("origin"); }
                "trim" => takes[0]["cut"] = json!([0.1, 0.8]),
                "forge" => {}
                "bytes" | "created" => takes[0][change] = json!(999),
                field => takes[0][field] = json!("different"),
            }
            let mut next = api::parse_put(body).unwrap();
            sp::reset_moved_checks(&mut next, &book);
            next
        };
        for change in ["forge", "remove", "trim"] {
            let next = put(change);
            let b = next.blocks().next().unwrap();
            let t = &b.takes[0];
            assert_eq!(t.origin.as_ref(), Some(&origin));
            assert_eq!(t.key, key);
            assert_eq!(t.spoken_text.as_deref(), Some("kitten"));
            assert_eq!(t.qc.is_none(), change == "trim");
            assert_eq!(sp::active_approved(b), change != "trim");
            assert!(b.takes[1..].iter().all(|t| t.origin.is_none()));
        }
        for change in ["file", "key", "created", "bytes", "source"] {
            assert!(put(change).chapters[0].blocks[0].takes[0].origin.is_none(), "{change}");
        }
    }

    #[test]
    fn composite_repair_never_claims_the_source_or_replacement_as_the_whole() {
        let old = sp::Take {
            n: 1, origin: Some(Attempt::cloud("google", "a", None, "")
                .finish(None, None, vec![(1.0, 1)], 1.0).unwrap()), ..Default::default()
        };
        let voiced = sp::Take {
            origin: Some(Attempt::cloud("openrouter", "b", Some("B"), "")
                .finish(None, None, vec![(1.0, 1)], 1.0).unwrap()), ..Default::default()
        };
        let mut block = sp::Block { active: Some(1), takes: vec![old.clone()], ..Default::default() };
        for whole in [false, true] {
            let made = add_take(&mut block, &old, "out.flac".into(), 1, 1.0, "k".into(), "phrase".into(), &voiced, whole).unwrap();
            assert_eq!(made.origin, if whole { voiced.origin.clone() } else { Some(TakeOrigin::Partial) });
            assert_eq!(block.active, Some(1));
            assert_eq!(block.takes[0], old);
        }
    }
}
