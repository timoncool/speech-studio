//! Recognition by transcribe.cpp (`dub_asr::tcpp`, shared with Dub Studio): Parakeet TDT v3 and Ultra, Nemotron 3.5.
//! CrisperWhisper uses audio.cpp and only needs the language helper here.

use crate::app::component_sessions::JobSnapshot;
use std::path::{Path, PathBuf};

pub use dub_asr::tcpp::{chosen, installed, knows, model, Build, Model};
#[cfg(test)]
pub use dub_asr::tcpp::MODELS;

pub(crate) fn recognition_member(id: &str) -> Result<(&'static str, String), String> {
    let model = model(id).ok_or("unsupported_model")?;
    Ok((model.component, format!("models/{}/{}", model.dir, model.file)))
}

pub(crate) fn recognise(
    bound: super::profiles::slots::Bound<'_, super::profiles::slots::Asr>,
    routes: &[serde_json::Value], input: super::profiles::slots::Recognition,
) -> Result<super::profiles::slots::Transcript, String> {
    let result = bound.run(routes, input, &crate::jobs::cancelled)?;
    if result.detected_language.as_ref().is_some_and(|lang| lang.trim().is_empty() || lang == "auto") {
        return Err("invalid_language".into());
    }
    Ok(result)
}

pub(crate) fn inputs(snapshot: &JobSnapshot, root: &Path, build: Build, model: Option<&Model>)
    -> Result<(PathBuf, PathBuf), String>
{
    let (unit, dir, file) = match model {
        Some(model) => (model.component, model.dir, model.file),
        None => ("langid", dub_tcpp::LANGID.dir, dub_tcpp::LANGID.file),
    };
    let weights = match super::acpp::selected(snapshot, unit)? {
        Some(lease) => lease.lookup(&format!("models/{dir}/{file}")).map_err(|e| format!("{unit}: {e:#}"))?,
        None => root.join(dir).join(file),
    };
    let engine = match super::acpp::selected(snapshot, build.dir())? {
        Some(lease) => {
            let library = lease.lookup(&format!("models/{}/{}", build.dir(), dub_tcpp::LIBRARY))
                .map_err(|e| format!("{}: {e:#}", build.dir()))?;
            if let Some(ggml) = dub_tcpp::OWN_GGML {
                lease.lookup(&format!("models/{}/{ggml}", build.dir())).map_err(|e| e.to_string())?;
            }
            lease.confirm(lease.generation(), false).map_err(|e| e.to_string())?;
            library.parent().ok_or("transcribe: invalid library path")?.to_owned()
        }
        None => dub_tcpp::engine_dir(root, build),
    };
    Ok((engine, weights))
}

pub(super) fn common_root(snapshot: &JobSnapshot, root: &Path, build: Build, model: Option<&Model>)
    -> Result<PathBuf, String>
{
    let (engine, weights) = inputs(snapshot, root, build, model)?;
    // TcppEngine and with_heard_language both derive their two paths from one root.
    let shared = engine.parent().ok_or("transcribe: invalid engine directory")?;
    if weights.parent().and_then(Path::parent) != Some(shared) {
        return Err("transcribe: separate engine and model generations require a verified common projection".into());
    }
    Ok(shared.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_name_their_model() {
        assert_eq!(chosen("", None).unwrap().id, "parakeet-v3");
        assert_eq!(chosen("parakeet", Some("ultra-int8")).unwrap().id, "parakeet-ultra");
        assert_eq!(chosen("parakeet", Some("int8")).unwrap().id, "parakeet-v3");
        assert_eq!(chosen("nemotron", None).unwrap().id, "nemotron");
        assert!(chosen("whisper", None).is_none());
    }
}
