use super::models;
use drama::{DramaEngine, DramaError};
#[cfg(any(windows, test))]
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Mode {
    pub ru_ipa_compat: Option<bool>,
    pub zh_pinyin: bool,
}

const UNVERIFIED: &str = "drama_runtime_unverified";
const UNSUPPORTED: &str = "drama_mode_unsupported";
const NO_SYMBOL: &str = "drama_ipa_symbol_missing";
const SET_FAILED: &str = "drama_ipa_set_failed";

#[cfg(test)]
thread_local! {
    pub(crate) static NATIVE_LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Capabilities {
    confirmed: bool,
    ru_ipa: bool,
    zh_pinyin: bool,
}

#[cfg(windows)]
fn runtime_at(data: &Path, physical: &Path) -> Result<speech_setup::DramaRuntime, String> {
    let component = speech_setup::manifest().into_iter().find(|c| c.id == models::DRAMA_TTS).ok_or(UNVERIFIED)?;
    let mut runtime = speech_setup::availability_at(data, physical, &component).drama_runtime.ok_or(UNVERIFIED)?;
    crate::components::packages::Snapshot::current().qualify_drama(&mut runtime);
    if runtime.verified_pin().is_none() || runtime.current_version.is_none() {
        return Err(UNVERIFIED.into());
    }
    Ok(runtime)
}

#[cfg(windows)]
impl Capabilities {
    fn from_runtime(runtime: &speech_setup::DramaRuntime) -> Self {
        let confirmed = runtime.state == speech_setup::DramaState::Confirmed
            && runtime.verified_pin().is_some() && runtime.current_version.is_some()
            && runtime.current_version == runtime.expected_version;
        Self { confirmed, ru_ipa: confirmed && runtime.ru_ipa, zh_pinyin: confirmed && runtime.zh_pinyin }
    }
}

#[cfg(windows)]
pub(crate) fn mandarin_version(data: &Path, root: &Path) -> Result<&'static str, String> {
    let runtime = runtime_at(data, root)?;
    admit(Mode { zh_pinyin: true, ..Mode::default() }, &Capabilities::from_runtime(&runtime))?;
    runtime.current_version.ok_or_else(|| UNVERIFIED.into())
}

#[cfg(windows)]
fn inspect(root: &Path, dll: &Path) -> Result<(Capabilities, Option<&'static str>, String, File), String> {
    use speech_setup::opened_identity;
    use std::os::windows::fs::OpenOptionsExt;

    let data = super::prepared_host::service_profile(root)?.unwrap_or_else(|| root.to_owned());
    // FK-062 probes DELETE access. Deny writes throughout, then deny replacement
    // as well and bind the inspection to the generation passed to Dub.
    let before = File::options().read(true).share_mode(5).open(dll).map_err(|_| UNVERIFIED)?;
    let identity = opened_identity(&before).map_err(|_| UNVERIFIED)?;
    let physical = dll.parent().and_then(Path::parent).ok_or(UNVERIFIED)?;
    let runtime = runtime_at(&data, physical)?;
    let guard = File::options().read(true).share_mode(1).open(dll).map_err(|_| UNVERIFIED)?;
    if opened_identity(&guard).map_err(|_| UNVERIFIED)? != identity {
        return Err(UNVERIFIED.into());
    }
    let caps = Capabilities::from_runtime(&runtime);
    let pin = runtime.verified_pin().ok_or(UNVERIFIED)?;
    Ok((caps, runtime.current_version, pin.sha256.to_owned(), guard))
}

#[cfg(any(windows, test))]
fn digest(file: &File) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut hash = Sha256::new();
    let mut reader = file;
    let mut buffer = vec![0; 65536];
    loop {
        crate::jobs::check_cancelled()?;
        let count = reader.read(&mut buffer).map_err(|_| UNVERIFIED)?;
        if count == 0 {
            return Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect());
        }
        hash.update(&buffer[..count]);
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Identity {
    pub(super) root: PathBuf,
    pub(super) limit: u32,
    pub(super) mode: Mode,
    capabilities: Capabilities,
    #[cfg(any(windows, test))]
    installation: Option<Installation>,
}

#[cfg(any(windows, test))]
#[derive(Clone, PartialEq)]
struct Installation {
    dll: speech_setup::FileIdentity,
    digest: String,
    version: Option<&'static str>,
    weights: Vec<(&'static str, speech_setup::FileIdentity)>,
}

pub(super) struct Prepared {
    pub(super) key: Identity,
    #[cfg(any(windows, test))]
    _guards: Vec<File>,
}

impl Prepared {
    #[cfg(windows)]
    pub(super) fn probe_identity(&self) -> Result<(&'static str, String), String> {
        if !self.key.capabilities.confirmed {
            return Err("missing_contract".into());
        }
        let installation = self.key.installation.as_ref().ok_or(UNVERIFIED)?;
        Ok((installation.version.ok_or(UNVERIFIED)?, installation.digest.clone()))
    }

    pub(super) fn capture(root: &Path, limit: u32, mode: Mode) -> Result<Self, String> {
        crate::jobs::check_cancelled()?;
        #[cfg(windows)]
        {
            Self::pin(root, limit, mode, inspect)
        }
        #[cfg(not(windows))]
        {
            let capabilities = Capabilities::default();
            admit(mode, &capabilities)?;
            Ok(Self {
                key: Identity {
                    root: root.into(), limit, mode, capabilities,
                    #[cfg(test)]
                    installation: None,
                },
                #[cfg(test)]
                _guards: Vec::new(),
            })
        }
    }

    #[cfg(any(windows, test))]
    fn pin(
        root: &Path, limit: u32, mode: Mode,
        verify: impl FnOnce(&Path, &Path) -> Result<(Capabilities, Option<&'static str>, String, File), String>,
    ) -> Result<Self, String> {
        use speech_setup::opened_identity;
        #[cfg(windows)]
        use std::os::windows::fs::OpenOptionsExt;

        let physical = root.canonicalize().map_err(|_| UNVERIFIED)?;
        let dll = models::drama_dll(&physical);
        let weights = physical.join(models::DRAMA_TTS);
        let mut guards = Vec::new();
        // File sharing alone does not pin the names of parent directories.
        for dir in [physical.as_path(), dll.parent().ok_or(UNVERIFIED)?, &weights] {
            let mut options = File::options();
            options.read(true);
            #[cfg(windows)]
            options.custom_flags(0x02000000).share_mode(3);
            guards.push(options.open(dir).map_err(|_| UNVERIFIED)?);
            if dir.canonicalize().map_err(|_| UNVERIFIED)? != dir {
                return Err(UNVERIFIED.into());
            }
        }
        let (capabilities, version, expected, guard) = verify(root, &dll)?;
        admit(mode, &capabilities)?;
        let identity = opened_identity(&guard).map_err(|_| UNVERIFIED)?;
        let digest = digest(&guard)?;
        if digest != expected || dll.canonicalize().map_err(|_| UNVERIFIED)? != dll {
            return Err(UNVERIFIED.into());
        }
        guards.push(guard);
        let component = speech_setup::manifest().into_iter().find(|c| c.id == "drama3").ok_or(UNVERIFIED)?;
        let mut files = Vec::new();
        for name in component.files.iter().filter_map(|file| file.dest_rel.strip_prefix("models/drama3/")) {
            crate::jobs::check_cancelled()?;
            let path = weights.join(name);
            let mut options = File::options();
            options.read(true);
            #[cfg(windows)]
            options.share_mode(1);
            let file = options.open(&path).map_err(|_| UNVERIFIED)?;
            if !file.metadata().map_err(|_| UNVERIFIED)?.is_file() || path.canonicalize().map_err(|_| UNVERIFIED)? != path {
                return Err(UNVERIFIED.into());
            }
            files.push((name, opened_identity(&file).map_err(|_| UNVERIFIED)?));
            guards.push(file);
        }
        if files.is_empty() || root.canonicalize().map_err(|_| UNVERIFIED)? != physical {
            return Err(UNVERIFIED.into());
        }
        let installation = Installation { dll: identity, digest, version, weights: files };
        Ok(Self {
            key: Identity { root: physical, limit, mode, capabilities, installation: Some(installation) },
            _guards: guards,
        })
    }

    pub(super) fn load(&self, max_len: u32) -> Result<DramaEngine, String> {
        let Identity { root, limit, mode, capabilities, .. } = &self.key;
        let dll = models::drama_dll(root);
        let weights = root.join(models::DRAMA_TTS);
        open(&dll, *mode, capabilities, *limit, crate::jobs::check_cancelled, std::thread::sleep, |ipa| {
            #[cfg(test)]
            NATIVE_LOADS.set(NATIVE_LOADS.get() + 1);
            let engine = match ipa {
                None => DramaEngine::load_limited(&dll, &[], &weights, max_len, *limit),
                Some(_) => DramaEngine::load_limited_with_ipa(&dll, &[], &weights, max_len, *limit, ipa),
            }?;
            let actual = engine.ipa_mode();
            Ok((engine, actual))
        })
    }
}

#[cfg(test)]
pub(super) fn load(root: &Path, max_len: u32, limit: u32, mode: Mode) -> Result<DramaEngine, String> {
    Prepared::capture(root, limit, mode)?.load(max_len)
}

fn admit(mode: Mode, capabilities: &Capabilities) -> Result<(), String> {
    if mode != Mode::default() && !capabilities.confirmed {
        return Err(UNVERIFIED.into());
    }
    if (mode.ru_ipa_compat.is_some() && !capabilities.ru_ipa) || (mode.zh_pinyin && !capabilities.zh_pinyin) {
        return Err(UNSUPPORTED.into());
    }
    Ok(())
}

fn open<T>(
    dll: &Path, mode: Mode, capabilities: &Capabilities, limit: u32,
    check: impl Fn() -> Result<(), String>, sleep: impl Fn(Duration),
    mut load: impl FnMut(Option<bool>) -> Result<(T, Option<bool>), DramaError>,
) -> Result<T, String> {
    admit(mode, capabilities)?;
    check()?;
    let interrupted = std::cell::Cell::new(false);
    let result = super::library_retry::retry(
        || load(mode.ru_ipa_compat),
        |result| {
            let Err(DramaError::Load(message)) = result else { return false };
            if mode != Mode::default() {
                return false;
            }
            // Dub prefixes library errors with the DLL path, but export errors with the symbol.
            let Some(reason) = message.strip_prefix(&format!("{}: ", dll.display())) else { return false };
            reason == "LoadLibraryExW failed" || reason == libloading::Error::LoadLibraryExWUnknown.to_string()
        },
        || interrupted.get() || check().is_err(),
        |mut remaining| {
            while !remaining.is_zero() {
                let slice = remaining.min(Duration::from_millis(25));
                sleep(slice);
                remaining -= slice;
                if check().is_err() {
                    interrupted.set(true);
                    break;
                }
            }
        },
    )?;
    check()?;
    match result {
        Ok((engine, actual)) if actual == mode.ru_ipa_compat => Ok(engine),
        Ok(_) => Err(SET_FAILED.into()),
        Err(DramaError::Cancelled) => Err(crate::jobs::CANCELLED.into()),
        Err(DramaError::Load(message)) if message.starts_with("drama_set_ru_ipa_compat:") =>
            Err(NO_SYMBOL.into()),
        Err(DramaError::Engine(message)) if message.starts_with("drama_set_ru_ipa_compat (") =>
            Err(SET_FAILED.into()),
        Err(error) => {
            let detail = match error {
                DramaError::Engine(s) if s.contains("not enough VRAM for the expert cache") =>
                    "not enough VRAM for the expert cache",
                _ => "drama_load_failed",
            };
            Err(super::tts_host::drama_load_error(detail, limit))
        }
    }
}

#[cfg(test)]
pub(super) mod tests;

#[cfg(test)]
pub(super) fn fixture(root: &Path) {
    let dll = models::drama_dll(root);
    std::fs::create_dir_all(dll.parent().unwrap()).unwrap();
    std::fs::write(dll, b"first").unwrap();
    std::fs::create_dir_all(root.join(models::DRAMA_TTS)).unwrap();
    let component = speech_setup::manifest().into_iter().find(|c| c.id == "drama3").unwrap();
    for path in component.files.iter().filter_map(|file| file.dest_rel.strip_prefix("models/drama3/")) {
        std::fs::write(root.join(models::DRAMA_TTS).join(path), b"test").unwrap();
    }
}

#[cfg(test)]
pub(super) fn fixture_capture(root: &Path, limit: u32, mode: Mode) -> Result<Prepared, String> {
    Prepared::pin(root, limit, mode, |_, dll| {
        let caps = Capabilities { confirmed: true, ru_ipa: true, zh_pinyin: false };
        let expected = digest(&File::open(dll).unwrap())?;
        Ok((caps, Some("test"), expected, File::open(dll).unwrap()))
    })
}

#[cfg(test)]
#[test]
fn pinned_digest_rejects_same_size_replacement_before_loading() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root);
    let dll = models::drama_dll(root);
    let expected = digest(&File::open(&dll).unwrap()).unwrap();
    std::fs::write(dll, b"other").unwrap();
    let result = Prepared::pin(root, 0, Mode::default(), |_, path| {
        Ok((Capabilities::default(), None, expected, File::open(path).unwrap()))
    });
    assert_eq!(result.err().unwrap(), UNVERIFIED);
}

#[cfg(all(windows, test))]
#[test]
fn prepared_generation_denies_weight_writes_until_load_returns() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root);
    let layer = root.join(models::DRAMA_TTS).join("layer00.safetensors");
    let prepared = fixture_capture(root, 0, Mode::default()).unwrap();
    assert_eq!(File::options().write(true).open(&layer).unwrap_err().raw_os_error(), Some(32));
    drop(prepared);
    File::options().write(true).open(layer).unwrap();
}
