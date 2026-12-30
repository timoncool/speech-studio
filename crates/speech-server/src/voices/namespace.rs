use super::{checked_zip::{portable_keys, safe_name}, library::{self, AUDIO_EXTS, PHOTO_EXTS, CHANGED}};
use crate::speech::archive_import::{voice_state, voice_write_guard, ImportState, WriteGuard};
use std::{collections::BTreeSet, fs, path::Path};

pub(super) fn pending(dir: &Path, name: &str) -> Result<bool, String> {
    Ok(voice_state(dir, name)? == ImportState::Pending)
}

pub(super) fn snapshot_names(
    dir: &Path, name: &str, parent: &str, original: bool,
) -> Result<Vec<(String, bool)>, String> {
    if parent == name {
        return Err(CHANGED.into());
    }
    let ordered: BTreeSet<_> = [name, parent].into_iter().filter(|n| !n.is_empty())
        .map(|n| (portable_keys(n), n)).collect();
    let mut names = Vec::new();
    for (_, key) in ordered {
        if library::check_name(key)? != key || pending(dir, key)? {
            return Err(CHANGED.into());
        }
        scoped_family_files(dir, key, original)?;
        names.push((key.to_owned(), library::marker(dir, key)?.is_some()));
    }
    Ok(names)
}

pub(super) fn access(dir: &Path, name: &str) -> Result<(), String> {
    let dir = if dir.ends_with(".originals") { dir.parent().ok_or(CHANGED)? } else { dir };
    if pending(dir, name)? {
        return Err(CHANGED.into());
    }
    if dir.join(".archive-claims").try_exists().map_err(|e| e.to_string())? {
        if let Some(parent) = library::variant_parent(dir, name)? {
            if pending(dir, &parent)? {
                return Err(CHANGED.into());
            }
        }
    }
    Ok(())
}

fn base(name: &str) -> Option<&str> {
    let (base, suffix) = name.rsplit_once('.')?;
    portable_keys(suffix).iter().any(|key| {
        key.eq_ignore_ascii_case("words") || AUDIO_EXTS.iter().any(|ext| key.eq_ignore_ascii_case(ext))
    }).then_some(base)
}

pub(super) fn keys(name: &str) -> impl Iterator<Item = String> + '_ {
    portable_keys(name).into_iter().chain(base(name).into_iter().flat_map(portable_keys))
}

pub(super) fn allocate(dir: &Path, base: &str, occupied: &BTreeSet<String>) -> Result<String, String> {
    for candidate in candidates(base) {
        if !safe_name(&candidate) || library::check_name(&candidate)? != candidate {
            return Err(t!("voices-bad-name"));
        }
        if !keys(&candidate).any(|key| occupied.contains(&key)) && !pending(dir, &candidate)? {
            return Ok(candidate);
        }
    }
    Err(CHANGED.into())
}

pub(super) fn candidates(base: &str) -> impl Iterator<Item = String> + '_ {
    let base = if base.is_empty() { "Voice" } else { base };
    std::iter::once(base.to_owned()).chain((2u64..).map(move |i| format!("{base} {i}")))
}

pub(super) fn vacant(dir: &Path, name: &str) -> Result<(), String> {
    let (occupied, _) = library::occupied_names(dir)?;
    if keys(name).any(|key| occupied.contains(&key)) || pending(dir, name)? {
        return Err(CHANGED.into());
    }
    Ok(())
}

// A case-insensitive open cannot tell which spelling owns the sidecar.
pub(super) fn ownership(dir: &Path, name: &str) -> Result<(), String> {
    family_files(dir, name).map(|_| ())
}

pub(super) fn family_files(dir: &Path, name: &str) -> Result<BTreeSet<String>, String> {
    scoped_family_files(dir, name, true)
}

fn scoped_family_files(dir: &Path, name: &str, include_originals: bool) -> Result<BTreeSet<String>, String> {
    let family: BTreeSet<_> = keys(name).collect();
    let mut files = BTreeSet::new();
    let originals = include_originals.then(|| dir.join(".originals"));
    for folder in std::iter::once(dir).chain(originals.as_deref()) {
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: {e}", folder.display())),
        };
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let filename = entry.file_name();
            let file = filename.to_string_lossy();
            let Some((stem, ext)) = file.rsplit_once('.') else { continue };
            let ext = ext.to_ascii_lowercase();
            if !(AUDIO_EXTS.contains(&ext.as_str()) || PHOTO_EXTS.contains(&ext.as_str())
                || matches!(ext.as_str(), "json" | "txt" | "lab")) {
                continue;
            }
            if !keys(stem).any(|key| family.contains(&key)) {
                continue;
            }
            let alternate = stem.strip_prefix(name).and_then(|rest| rest.strip_prefix('.'))
                .is_some_and(|suffix| (ext == "json" && suffix == "words")
                    || (ext == "txt" && AUDIO_EXTS.contains(&suffix.to_ascii_lowercase().as_str())));
            if (stem != name && !alternate) || !entry.file_type().map_err(|e| e.to_string())?.is_file() {
                return Err(CHANGED.into());
            }
            if folder == dir {
                files.insert(file.into_owned());
            }
        }
    }
    Ok(files)
}

pub(super) fn check_family_pending(dir: &Path, name: &str) -> Result<(), String> {
    library::marker(dir, name)?;
    check_pending_aliases(dir, name)
}

pub(super) fn check_pending_aliases(dir: &Path, name: &str) -> Result<(), String> {
    let family: BTreeSet<_> = keys(name).collect();
    let work = dir.join(library::WORK);
    let entries = match fs::read_dir(&work) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", work.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let filename = entry.file_name();
        let file = filename.to_string_lossy();
        let Some((stem, ext)) = file.rsplit_once('.') else { continue };
        if ext.eq_ignore_ascii_case("snapshot") && file != format!("{name}.snapshot")
            && keys(stem).any(|key| family.contains(&key)) {
            return Err(CHANGED.into());
        }
        if file != format!("{name}.pending") && ext.eq_ignore_ascii_case("pending")
            && keys(stem).any(|key| family.contains(&key)) {
            if !entry.file_type().map_err(|e| e.to_string())?.is_file()
                || entry.metadata().map_err(|e| e.to_string())?.len() != 0 {
                return Err(CHANGED.into());
            }
            library::marker(dir, stem)?;
        }
    }
    Ok(())
}

pub(super) fn writers<'a>(dir: &Path, names: impl IntoIterator<Item = &'a str>) -> Result<Vec<WriteGuard>, String> {
    let ordered: BTreeSet<_> = names.into_iter().map(|name| (portable_keys(name), name)).collect();
    let mut guards = Vec::new();
    for (_, name) in ordered {
        access(dir, name)?;
        guards.push(voice_write_guard(dir, name).map_err(|error| {
            if error.ends_with(": import busy") || error.ends_with(": import pending") {
                CHANGED.to_owned()
            } else {
                error
            }
        })?);
    }
    Ok(guards)
}

// Private staging and loose legacy files have no publication infrastructure.
pub(super) fn direct<'a>(dir: &Path, names: impl IntoIterator<Item = &'a str>) -> Result<Vec<WriteGuard>, String> {
    for folder in [library::WORK, ".archive-locks", ".archive-claims"] {
        if dir.join(folder).try_exists().map_err(|e| e.to_string())? {
            return writers(dir, names);
        }
    }
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_slot_does_not_hide_a_colliding_stem_or_mask_a_real_variant_card() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::create_dir(dir.join(".archive-claims")).unwrap();
        fs::create_dir(dir.join(".work")).unwrap();
        fs::write(dir.join("A.wav"), b"base").unwrap();
        fs::write(dir.join("A.words.wav"), b"other").unwrap();
        fs::write(dir.join("A.words.json"), b"[]").unwrap();
        assert!(library::audio_path(dir, "A.words").is_some());
        assert!(library::voice_revision(dir, "A.words").is_ok());
        assert!(library::occupied_names(dir).unwrap().1.contains("A.words"));
        assert!(library::read_card(dir, "A.words").is_err());
        assert!(ownership(dir, "A").is_err());
        fs::write(dir.join("A.words.json"), br#"{"variant_of":"Parent","variant":"soft"}"#).unwrap();
        fs::write(dir.join(".work/Parent.pending"), [1]).unwrap();
        assert_eq!(library::published(dir, "A.words").unwrap_err(), CHANGED);
    }

    #[test]
    fn sidecars_reserve_the_portable_family_but_lock_files_do_not() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::create_dir(dir.join(".originals")).unwrap();
        fs::create_dir(dir.join(".work")).unwrap();
        for file in ["Éva.lab", "Éva 2.json", "Éva 3.MP3.txt", "Éva 4.words.json",
            ".originals/Éva 5.webp", ".originals/Éva 6.flac", ".work/Éva 7.lock"] {
            fs::write(dir.join(file), b"{}").unwrap();
        }
        assert_eq!(library::free_name(dir, "e\u{301}va"), "e\u{301}va 7");
        assert!(vacant(dir, "ÉVA.WAV").is_err());
        assert!(library::list(dir).0.is_empty());
    }

    #[test]
    fn unreadable_namespace_and_invalid_claims_do_not_authorize_creation() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let unavailable = dir.join("volume");
        fs::write(&unavailable, b"not a directory").unwrap();
        assert!(vacant(&unavailable, "A").is_err());
        assert_eq!(library::free_name(&unavailable, "A"), "");
        fs::create_dir(dir.join(".archive-claims")).unwrap();
        let receipt = dir.join(".archive-claims/broken.claim");
        fs::write(&receipt, b"incomplete").unwrap();
        assert!(access(dir, "A").is_err());
        assert!(writers(dir, ["A"]).is_err());
        assert_eq!(library::free_name(dir, "A"), "");
        fs::remove_file(receipt).unwrap();
        assert_eq!(library::free_name(dir, "A"), "A");
        assert!(writers(dir, ["A"]).is_ok());
    }

    #[test]
    fn competing_destination_releases_the_source_and_never_hides_an_existing_voice() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join("A.wav"), b"original").unwrap();
        let competing = voice_write_guard(dir, "Straẞe.words").unwrap();
        assert_eq!(library::rename(dir, "A", "STRASSE").unwrap_err(), CHANGED);
        assert!(library::get(dir, "A").is_ok());
        assert!(voice_write_guard(dir, "A").is_ok());
        drop(competing);
        library::rename(dir, "A", "STRASSE").unwrap();
        assert_eq!(fs::read(dir.join("STRASSE.wav")).unwrap(), b"original");
    }
}
