use super::*;
use crate::text::pron_dict;

pub(super) fn capture(
    paths: &SpeechPaths, book: &SpeechProject, block: &Block, mapped: &MappedReading,
    reading: &pt::Reading, language: &pt::LanguagePlan,
) -> Result<String, String> {
    let compiled = pron_dict::compiled_with_global(&paths.repo_root, &book.dictionary)?;
    let voice = effective_voice(paths, book, block)?;
    let stress = book.settings.auto_stress && crate::engines::stress::installed(&paths.repo_root);
    // Bind the already prepared map rather than invoking stress annotation a second time.
    let version = hash(&(
        reading, language, compiled.content_key(), book.engine_of(block), voice,
        book.settings.normalize, &book.settings.normalize_off, stress,
        &mapped.map.sn.dst_hash, &mapped.map.nu.dst_hash, &mapped.map.ue.dst_hash,
    ))?;
    if version != mapped.map.version {
        return Err("stale preparation or dictionary".into());
    }
    let stress_model = stress.then(|| crate::engines::stress::omograph_model(&paths.models_root));
    hash(&(&book.dictionary, compiled.content_key(), stress_model))
}
