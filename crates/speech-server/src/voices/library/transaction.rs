use std::fs::{self, File};
use std::path::{Path, PathBuf};

use super::{audio_path, audio_revision, check_name, read_card, read_words, transcript_files, versioned,
    voice_revision, VoiceCard, AUDIO_EXTS, CHANGED, ORIGINALS, PHOTO_EXTS, WORK};
use serde_json::Value;

pub(super) fn regular(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(true),
        Ok(_) => Err(format!("{}: not a regular file", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn work(dir: &Path, name: &str) -> Result<PathBuf, String> {
    if check_name(name)? != name {
        return Err(t!("voices-bad-name"));
    }
    let work = dir.join(WORK);
    fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    Ok(work)
}

pub(in crate::voices) fn lock(dir: &Path, name: &str) -> Result<File, String> {
    let path = work(dir, name)?.join(format!("{name}.lock"));
    let file = File::options().create(true).truncate(false).read(true).write(true).open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    file.try_lock().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => CHANGED.to_string(),
        _ => format!("{}: {e}", path.display()),
    })?;
    Ok(file)
}

// A.words.json and A.mp3.txt each have two possible owners, in either direction.
pub(super) fn check_slots(dir: &Path, name: &str) -> Result<(), String> {
    let ambiguous = || format!("{name}: ambiguous voice sidecar");
    for ext in AUDIO_EXTS.into_iter().chain(["words"]) {
        if audio_path(dir, &format!("{name}.{ext}")).is_some()
            || audio_path(dir, &format!("{name}.{}", ext.to_ascii_uppercase())).is_some()
        {
            return Err(ambiguous());
        }
    }
    if let Some((base, ext)) = name.rsplit_once('.') {
        if (ext.eq_ignore_ascii_case("words") || AUDIO_EXTS.iter().any(|e| e.eq_ignore_ascii_case(ext)))
            && audio_path(dir, base).is_some()
        {
            return Err(ambiguous());
        }
    }
    if regular(&dir.join(format!("{name}.words.json")))? && read_words(dir, name).is_none() {
        return Err(ambiguous());
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Part { Audio, Text, Words, Card }

fn files(dir: &Path, name: &str) -> Result<Vec<(Part, PathBuf)>, String> {
    let mut files = Vec::new();
    for ext in AUDIO_EXTS {
        let path = dir.join(format!("{name}.{ext}"));
        if regular(&path)? {
            if !files.is_empty() {
                return Err(format!("{name}: multiple audio files"));
            }
            files.push((Part::Audio, path));
        }
    }
    for path in transcript_files(dir, name)? {
        files.push((Part::Text, path));
    }
    for (kind, ext) in [(Part::Words, "words.json"), (Part::Card, "json")] {
        let path = dir.join(format!("{name}.{ext}"));
        if regular(&path)? {
            files.push((kind, path));
        }
    }
    Ok(files)
}

pub(super) fn revisions(dir: &Path, name: &str) -> Result<(String, String), String> {
    revisions_of(files(dir, name)?)
}

fn revisions_of(entries: Vec<(Part, PathBuf)>) -> Result<(String, String), String> {
    let mut hash = blake3::Hasher::new();
    let mut audio = None;
    for (part, path) in entries {
        let digest = audio_revision(&path)?;
        let file = path.file_name().expect("voice file").as_encoded_bytes();
        hash.update(&(file.len() as u64).to_le_bytes());
        hash.update(file);
        hash.update(digest.as_bytes());
        if part == Part::Audio {
            audio = Some(digest);
        }
    }
    Ok((hash.finalize().to_hex().to_string(), audio.ok_or(CHANGED)?))
}

pub(super) fn publish<T>(
    stage: tempfile::TempDir,
    moves: impl IntoIterator<Item = (PathBuf, PathBuf)>,
    mut move_file: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    finish: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let mut undo = Vec::new();
    let result = (|| {
        for (from, to) in moves {
            move_file(&from, &to).map_err(|e| format!("{} -> {}: {e}", from.display(), to.display()))?;
            undo.push((to, from));
        }
        finish()
    })();
    result.map_err(|mut error| {
        let mut failed = false;
        for (src, dst) in undo.into_iter().rev() {
            if let Err(e) = move_file(&src, &dst) {
                failed = true;
                error.push_str(&format!("; rollback {} -> {}: {e}", src.display(), dst.display()));
            }
        }
        if failed {
            error.push_str(&format!("; recovery: {}", stage.keep().display()));
        }
        error
    })
}

#[derive(PartialEq)]
pub(super) enum Change {
    Import,
    Card,
    Transcript,
    Words,
    Audio,
    Trim,
    Restore(String),
}

pub(super) struct Transaction {
    stage: tempfile::TempDir,
    pub(super) next: PathBuf,
    dir: PathBuf,
    name: String,
    expected: String,
}

pub(in crate::voices) struct Snapshot {
    pub(super) tx: Transaction,
    pub(in crate::voices) audio: PathBuf,
    pub(in crate::voices) card: VoiceCard,
    pub(in crate::voices) revision: String,
}

impl Snapshot {
    pub(in crate::voices) fn for_edit(dir: &Path, name: &str, expected: Option<&str>) -> Result<Self, String> {
        let _read = super::read_lock(dir, name)?;
        Self::capture(dir, name, expected)
    }

    pub(in crate::voices) fn capture(dir: &Path, name: &str, expected: Option<&str>) -> Result<Self, String> {
        let revision = voice_revision(dir, name)?;
        if expected.is_some_and(|e| e != revision) {
            return Err(CHANGED.into());
        }
        let tx = Transaction::new(dir, name, &revision)?;
        let source = tx.source();
        tx.copy_bundle(dir, &source, &revision)?;
        let audio = audio_path(&source, name).ok_or(CHANGED)?;
        let card = read_card(&source, name)?;
        Ok(Self { tx, audio, card, revision })
    }

    pub(in crate::voices) fn process<T>(&self, work: impl FnOnce(&Self) -> Result<T, String>) -> Result<T, String> {
        let input = crate::voices::RenderInput::open(&self.audio)?;
        if revisions(&self.tx.source(), &self.tx.name)?.0 != self.revision {
            return Err(CHANGED.into());
        }
        #[cfg(windows)]
        let (recording, _route) = {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
            };
            // MoveFileW needs write sharing on the destination directory. Keep the
            // route pinned against renames, but allow independent live edits during ASR.
            let mut route = Vec::new();
            let mut shared = Vec::new();
            for dir in [self.tx.dir.clone(), self.tx.dir.join(WORK)] {
                let handle = File::options().read(true).access_mode(FILE_READ_ATTRIBUTES | FILE_TRAVERSE)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                shared.push(super::file_key(&handle)?);
                route.push(handle);
            }
            for handle in input.route_handles() {
                if !shared.contains(&super::file_key(handle)?) {
                    route.push(handle.try_clone().map_err(|e| e.to_string())?);
                }
            }
            let recording = input.file().try_clone().map_err(|e| e.to_string())?;
            drop(input);
            (recording, route)
        };
        let value = work(self)?;
        #[cfg(windows)]
        let input = {
            let current = crate::voices::RenderInput::open(&self.audio)?;
            if super::file_key(current.file())? != super::file_key(&recording)? {
                return Err(CHANGED.into());
            }
            current
        };
        input.verify(&self.audio)?;
        Ok(value)
    }
}

impl Transaction {
    pub(super) fn source(&self) -> PathBuf {
        self.stage.path().join("source")
    }

    pub(super) fn new(dir: &Path, name: &str, expected: &str) -> Result<Self, String> {
        let stage = tempfile::tempdir_in(work(dir, name)?).map_err(|e| e.to_string())?;
        let next = stage.path().join("next");
        fs::create_dir(&next).map_err(|e| format!("{}: {e}", next.display()))?;
        Ok(Self { stage, next, dir: dir.into(), name: name.into(), expected: expected.into() })
    }

    pub(super) fn copy_bundle(&self, dir: &Path, to: &Path, expected: &str) -> Result<(), String> {
        check_slots(dir, &self.name)?;
        fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
        for (_, path) in files(dir, &self.name)? {
            fs::copy(&path, to.join(path.file_name().expect("voice file")))
                .map_err(|e| format!("{}: {e}", path.display()))?;
        }
        if voice_revision(to, &self.name)? != expected {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub(super) fn commit(self, change: Change) -> Result<Value, String> {
        self.commit_with(change, super::move_install)
    }

    pub(super) fn commit_with(self, change: Change, move_file: impl FnMut(&Path, &Path) -> std::io::Result<()>) -> Result<Value, String> {
        self.commit_checked(change, move_file, || Ok(()))
    }

    pub(super) fn commit_checked(
        self, change: Change, move_file: impl FnMut(&Path, &Path) -> std::io::Result<()>,
        check: impl FnOnce() -> Result<(), String>,
    ) -> Result<Value, String> {
        self.commit_verified(change, move_file, check, || Ok(()))
    }

    pub(super) fn commit_verified(
        self, change: Change, move_file: impl FnMut(&Path, &Path) -> std::io::Result<()>,
        check: impl FnOnce() -> Result<(), String>, verify: impl FnOnce() -> Result<(), String>,
    ) -> Result<Value, String> {
        let Self { stage, next, dir, name, expected } = self;
        let previous = stage.path().join("previous");
        fs::create_dir(&previous).map_err(|e| format!("{}: {e}", previous.display()))?;
        let originals = dir.join(ORIGINALS);
        check_slots(&next, &name)?;
        let staged = files(&next, &name)?;
        let _guard = lock(&dir, &name)?;
        check()?;
        check_slots(&dir, &name)?;
        let live = files(&dir, &name)?;
        let mut planned = staged.clone();
        let mut save = Vec::new();
        let mut install = Vec::new();
        if change == Change::Import {
            if !live.is_empty() || !files(&originals, &name)?.is_empty() {
                return Err(CHANGED.into());
            }
            for ext in PHOTO_EXTS {
                let file = format!("{name}.{ext}");
                if regular(&dir.join(&file))? {
                    return Err(CHANGED.into());
                }
                if regular(&next.join(&file))? {
                    install.push((next.join(&file), dir.join(file)));
                }
            }
        }
        for (part, path) in live {
            let replace = match change {
                Change::Card => part == Part::Card,
                Change::Words => part == Part::Words,
                Change::Transcript => part != Part::Audio,
                Change::Audio => matches!(part, Part::Audio | Part::Card),
                Change::Trim | Change::Restore(_) | Change::Import => true,
            };
            if replace {
                let backup = previous.join(path.file_name().expect("voice file"));
                save.push((path, backup));
            } else {
                planned.push((part, path));
            }
        }
        // The unchanged parts stay in place. Preserve the pack transcript order within Part::Text.
        planned.sort_by_key(|(part, _)| *part);
        let planned_revision = revisions_of(planned)?.0;
        let mut saving_original = false;
        if matches!(change, Change::Audio | Change::Trim) {
            check_slots(&originals, &name)?;
            if audio_path(&originals, &name).is_none() {
                if !files(&originals, &name)?.is_empty() {
                    return Err(format!("{name}: incomplete original"));
                }
                saving_original = true;
                for (_, path) in files(&stage.path().join("source"), &name)?.into_iter().rev() {
                    let target = originals.join(path.file_name().expect("voice file"));
                    install.push((path, target));
                }
            }
        }
        if matches!(change, Change::Restore(_)) {
            check_slots(&originals, &name)?;
            let kept = previous.join(ORIGINALS);
            fs::create_dir(&kept).map_err(|e| format!("{}: {e}", kept.display()))?;
            for (_, path) in files(&originals, &name)? {
                let backup = kept.join(path.file_name().expect("voice file"));
                save.push((path, backup));
            }
        }
        // Hide audio first, publish it last.
        for (_, path) in staged.into_iter().rev() {
            let target = dir.join(path.file_name().expect("voice file"));
            install.push((path, target));
        }
        let source = stage.path().join("source");
        super::publish_owned(stage, save.into_iter().chain(install), move_file, || {
            if change != Change::Import && voice_revision(&dir, &name)? != expected {
                return Err(CHANGED.into());
            }
            if let Change::Restore(original) = &change {
                if voice_revision(&originals, &name)? != *original {
                    return Err(CHANGED.into());
                }
            }
            if saving_original {
                if revisions(&source, &name)?.0 != expected {
                    return Err(CHANGED.into());
                }
                fs::create_dir_all(&originals).map_err(|e| format!("{}: {e}", originals.display()))?;
            }
            Ok(())
        }, || {
            if saving_original && revisions(&originals, &name)?.0 != expected {
                return Err(CHANGED.into());
            }
            let result = versioned(&dir, &name)?;
            if result["revision"] != planned_revision {
                return Err(CHANGED.into());
            }
            verify()?;
            Ok(result)
        })
    }
}
