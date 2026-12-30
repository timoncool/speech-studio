use super::models;
use drama::{DramaEngine, DramaError};
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Mode {
    pub ru_ipa_compat: Option<bool>,
    pub zh_pinyin: bool,
}

const UNVERIFIED: &str = "drama_runtime_unverified";
const UNSUPPORTED: &str = "drama_mode_unsupported";
const NO_SYMBOL: &str = "drama_ipa_symbol_missing";
const SET_FAILED: &str = "drama_ipa_set_failed";

#[derive(Default)]
struct Capabilities {
    confirmed: bool,
    ru_ipa: bool,
    zh_pinyin: bool,
}

#[cfg(windows)]
fn inspect(root: &Path, dll: &Path) -> Result<(Capabilities, std::fs::File), String> {
    use speech_setup::{opened_identity, DramaState};
    use std::fs::File;
    use std::os::windows::fs::OpenOptionsExt;

    let component = speech_setup::manifest().into_iter().find(|c| c.id == "drama3").ok_or(UNVERIFIED)?;
    let data = super::prepared_host::service_profile(root)?.unwrap_or_else(|| root.to_owned());
    // FK-062 probes DELETE access. Deny writes throughout, then deny replacement
    // as well and bind the inspection to the generation passed to Dub.
    let before = File::options().read(true).share_mode(5).open(dll).map_err(|_| UNVERIFIED)?;
    let identity = opened_identity(&before).map_err(|_| UNVERIFIED)?;
    let runtime = speech_setup::availability_at(&data, root, &component).drama_runtime.ok_or(UNVERIFIED)?;
    let confirmed = match runtime.state {
        DramaState::Confirmed => true,
        DramaState::Outdated => false,
        _ => return Err(UNVERIFIED.into()),
    };
    let guard = File::options().read(true).share_mode(1).open(dll).map_err(|_| UNVERIFIED)?;
    if opened_identity(&guard).map_err(|_| UNVERIFIED)? != identity {
        return Err(UNVERIFIED.into());
    }
    Ok((Capabilities { confirmed, ru_ipa: runtime.ru_ipa, zh_pinyin: runtime.zh_pinyin }, guard))
}

pub(super) fn load(root: &Path, max_len: u32, limit: u32, mode: Mode) -> Result<DramaEngine, String> {
    let dll = models::drama_dll(root);
    let weights = root.join(models::DRAMA_TTS);
    crate::jobs::check_cancelled()?;
    #[cfg(windows)]
    let (capabilities, _guard) = inspect(root, &dll)?;
    #[cfg(not(windows))]
    let capabilities = Capabilities::default();
    open(mode, &capabilities, limit, crate::jobs::check_cancelled, std::thread::sleep, |ipa| {
        let engine = match ipa {
            None => DramaEngine::load_limited(&dll, &[], &weights, max_len, limit),
            Some(_) => DramaEngine::load_limited_with_ipa(&dll, &[], &weights, max_len, limit, ipa),
        }?;
        let actual = engine.ipa_mode();
        Ok((engine, actual))
    })
}

fn open<T>(
    mode: Mode, capabilities: &Capabilities, limit: u32,
    check: impl Fn() -> Result<(), String>, sleep: impl Fn(Duration),
    mut load: impl FnMut(Option<bool>) -> Result<(T, Option<bool>), DramaError>,
) -> Result<T, String> {
    let plain = mode == Mode::default();
    if !plain && !capabilities.confirmed {
        return Err(UNVERIFIED.into());
    }
    if (mode.ru_ipa_compat.is_some() && !capabilities.ru_ipa) || (mode.zh_pinyin && !capabilities.zh_pinyin) {
        return Err(UNSUPPORTED.into());
    }
    let mut delays = [250, 500].into_iter();
    loop {
        check()?;
        // Dub owns the library and performs probe, load and configuration in one call.
        let result = load(mode.ru_ipa_compat);
        check()?;
        match result {
            Ok((engine, actual)) if actual == mode.ru_ipa_compat => return Ok(engine),
            Ok(_) => return Err(SET_FAILED.into()),
            Err(DramaError::Cancelled) => return Err(crate::jobs::CANCELLED.into()),
            Err(DramaError::Load(message)) if message.starts_with("drama_set_ru_ipa_compat:") =>
                return Err(NO_SYMBOL.into()),
            Err(DramaError::Engine(message)) if message.starts_with("drama_set_ru_ipa_compat (") =>
                return Err(SET_FAILED.into()),
            Err(error) => {
                if plain && matches!(&error, DramaError::Load(s) if s.contains("LoadLibraryExW failed")) {
                    if let Some(ms) = delays.next() {
                        tracing::warn!("drama 3: library load failed, retrying in {ms} ms");
                        sleep(Duration::from_millis(ms));
                        continue;
                    }
                }
                let detail = match error {
                    DramaError::Engine(s) if s.contains("not enough VRAM for the expert cache") =>
                        "not enough VRAM for the expert cache",
                    _ => "drama_load_failed",
                };
                return Err(super::tts_host::drama_load_error(detail, limit));
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
