mod api;
#[path = "speech/package/checked_zip.rs"]
pub(crate) mod checked_zip;
pub(crate) mod fx;
mod jobs;
mod library;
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
mod transfer;
pub(crate) mod voxcpm_train;
pub(crate) mod voxcpm_adapter;
pub(crate) mod voxcpm_profile;
pub(crate) mod voxcpm_data;
pub(crate) mod voxcpm_process;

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
    match lookup_audio(dir, name) {
        Ok(audio) => audio,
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
    if pinned_reference(dir, name) {
        return library::read_transcript(dir, name);
    }
    let _visible = library::published(dir, name).ok()?;
    library::read_transcript(dir, name).filter(|_| {
        _visible.is_some() || matches!(library::published(dir, name), Ok(None))
    })
}
pub(crate) fn prepare_reference(
    voices: &std::path::Path, name: &str, limit: f64, take: u32,
) -> Result<(std::path::PathBuf, Option<String>), String> {
    let _bundle = library::read_lock(voices, name)?;
    reference::prepare_reference(voices, name, limit, take)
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

pub(crate) mod http {
    pub(crate) use super::api::{
        asr_options, clean, commit_voice_archive, delete, denoise, design, design_keep, design_sample, enqueue, export, export_zip, import,
        import_zip_with, prepare_voice_archive, PreparedVoiceArchive,
        import_zip_route, level, list, listing, photo, ref_apply, ref_candidates, ref_select, rename, restore, sample, set_card, set_photo, set_transcript,
        transcribe, transfer, transfer_keep, transfer_sample,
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
