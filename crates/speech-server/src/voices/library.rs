//! Голоса-персоны. Голос — файл `voices/<имя>.<wav|mp3|flac|m4a|ogg>` с транскриптом рефа `<имя>.txt` рядом (формат
//! Dub Studio и войспака: такие папки читаются как есть). Карточка персоны — `<имя>.json`, фото — `<имя>.<jpg|png|webp>`.
//! Голоса без карточки получают её по имени (`RU_Female_…` войспака: язык и пол).
//! Исходник голоса до очистки хранится в `voices/.originals/`, чтобы очистку можно было отменить.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::platform::fs::write_atomic;
use crate::voices::ref_pick::Word;
use super::namespace;

mod transaction;
#[cfg(test)]
mod snapshot_tests;
use transaction::{Change, Transaction, regular};
pub(super) use transaction::{Snapshot, lock};

pub const AUDIO_EXTS: [&str; 5] = ["wav", "mp3", "flac", "m4a", "ogg"];
pub const PHOTO_EXTS: [&str; 3] = ["jpg", "png", "webp"];
const ORIGINALS: &str = ".originals";
pub(super) const WORK: &str = ".work";
pub(super) const ARCHIVE_LOCK: &str = ".archive-import";
// An edit can temporarily move both audio and card out of the library.
// Dependency scans must exclude that interval even before names are known.
pub(super) const BUNDLE_MOVES: &str = ".bundle-moves";

// The route must cover project discovery as well as the actual rename. Shared
// access lets the library join that scope while excluding an entire ZIP batch.
pub(super) fn namespace_access(dir: &Path) -> Result<std::fs::File, String> {
    let work = dir.join(WORK);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    shared_namespace(&work)
}

fn shared_namespace(work: &Path) -> Result<std::fs::File, String> {
    try_shared(namespace_file(work)?, work)
}

fn try_shared(guard: std::fs::File, work: &Path) -> Result<std::fs::File, String> {
    guard.try_lock_shared().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => CHANGED.to_owned(),
        _ => format!("{}: {e}", work.display()),
    })?;
    Ok(guard)
}

pub(super) fn read_lock(dir: &Path, name: &str) -> Result<std::fs::File, String> {
    if name != BUNDLE_MOVES {
        namespace::access(dir, name)?;
    }
    let path = dir.join(WORK).join(format!("{name}.lock"));
    try_shared(lock_file(dir, name)?, &path)
}

pub(super) fn listed_version(dir: &Path, name: &str) -> Result<Value, String> {
    let path = dir.join(WORK).join(format!("{name}.lock"));
    let guard = match std::fs::File::open(&path) {
        Ok(file) => Some(try_shared(file, &path)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let snapshot = read_published(dir, name, || versioned(dir, name))?;
    if guard.is_none() && path.try_exists().map_err(|e| e.to_string())? {
        return Err(CHANGED.into());
    }
    Ok(snapshot)
}

fn lock_file(dir: &Path, name: &str) -> Result<std::fs::File, String> {
    if check_name(name)? != name {
        return Err(t!("voices-bad-name"));
    }
    let work = dir.join(WORK);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let path = work.join(format!("{name}.lock"));
    let file = std::fs::File::options().read(true).write(true).create(true).truncate(false)
        .open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(file)
}

// Wait before taking any per-voice locks. The transaction still checks its
// own revision after a dependency scan or a large batch has finished.
fn edit_access(dir: &Path) -> Result<std::fs::File, String> {
    let file = lock_file(dir, BUNDLE_MOVES)?;
    file.lock_shared().map_err(|e| e.to_string())?;
    Ok(file)
}

fn namespace_file(work: &Path) -> Result<std::fs::File, String> {
    let path = work.join(format!("{ARCHIVE_LOCK}.lock"));
    std::fs::File::options().read(true).write(true).create(true).truncate(false)
        .open(&path).map_err(|e| format!("{}: {e}", path.display()))
}

// Unlike an edit, stopping the microphone cannot be retried. The WAV is already
// closed; wait for the batch without holding a voice lock needed by rollback.
fn recording_access(dir: &Path) -> Result<std::fs::File, String> {
    let work = dir.join(WORK);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let guard = namespace_file(&work)?;
    guard.lock_shared().map_err(|e| format!("{}: {e}", work.display()))?;
    Ok(guard)
}

impl Transaction {
    // All transaction staging directories live directly under the library's .work.
    // Creation needs the namespace; an edit is guarded by its own revision
    // and must only conflict with publication of this particular identity.
    fn commit_edit(self, name: &str, change: Change) -> Result<Value, String> {
        let work = self.next.ancestors().nth(2).filter(|p| p.ends_with(WORK)).ok_or(CHANGED)?;
        let dir = work.parent().ok_or(CHANGED)?.to_owned();
        let creating = change == Change::Import;
        let card = creating.then(|| stored_card(&self.next, name)).transpose()?;
        let parent = card.as_ref().map(|c| c.variant_of.as_str()).filter(|parent| !parent.is_empty());
        let _writers = namespace::writers(&dir, std::iter::once(name).chain(parent))?;
        let _namespace = creating.then(|| shared_namespace(work)).transpose()?;
        let _moves = edit_access(&dir)?;
        self.commit_checked(change, move_install, || {
            check_pending(&dir, name)?;
            if let Some(card) = &card {
                check_variant(&dir, name, card)?;
                namespace::vacant(&dir, name)
            } else {
                namespace::ownership(&dir, name)
            }
        })
    }
}

fn mutation_guards(dir: &Path, names: &[&str]) -> Result<Vec<std::fs::File>, String> {
    // Direct operations on loose voice files must not leave a .work directory.
    // Both the HTTP routes and import create it before inspecting any voices.
    if !dir.join(WORK).try_exists().map_err(|e| e.to_string())? {
        return Ok(Vec::new());
    }
    let mut guards = vec![namespace_access(dir)?];
    for name in names {
        guards.push(lock(dir, name)?);
    }
    Ok(guards)
}

pub(super) const CHANGED: &str = "voice_source_changed";

const PUBLICATION: &str = ".publication";

fn publication_file(dir: &Path) -> Result<std::fs::File, String> {
    let path = dir.join(WORK).join(PUBLICATION);
    std::fs::File::options().read(true).write(true).create(true).truncate(false)
        .open(&path).map_err(|e| format!("{}: {e}", path.display()))
}

// Only the final project save and marker release need to appear indivisible.
// During extraction, remapping and rollback readers still see the old set.
pub(crate) fn project_publication(dir: &Path) -> Result<std::fs::File, String> {
    let file = publication_file(dir)?;
    file.lock().map_err(|e| e.to_string())?;
    Ok(file)
}

fn collection_view(dir: &Path) -> Result<Option<std::fs::File>, String> {
    let path = dir.join(WORK).join(PUBLICATION);
    match std::fs::File::open(&path) {
        Ok(file) => {
            file.lock_shared().map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(Some(file))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

// Unlike the mutation lock, publication locks cover only new names. A reader
// can still use the rest of the library while a project is being installed.
pub(super) fn published(dir: &Path, name: &str) -> Result<Option<std::fs::File>, String> {
    let _view = collection_view(dir)?;
    check_pending(dir, name)
}

// The archive lock serializes batches. A prepared receipt locates a save
// interrupted before confirmation. A committed receipt never consults it.
const JOURNAL: &str = ".publishing";

pub(crate) fn bind_project(dir: &Path, source: &Path) -> Result<(), String> {
    let document = source.canonicalize().map_err(|e| e.to_string())?;
    let path = dir.join(WORK).join(JOURNAL).join("prepared");
    let file = tempfile::NamedTempFile::new_in(dir.join(WORK)).map_err(|e| e.to_string())?;
    serde_json::to_writer(file.as_file(), &document).map_err(|e| e.to_string())?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    file.persist_noclobber(path).map_err(|e| e.to_string())?;
    Ok(())
}

// Only the atomic project rename may consume the prepared source while the
// receipt exists. In particular it must not belong to a TempDir on unwind.
pub(crate) fn publish_document(
    dir: &Path, document: tempfile::NamedTempFile, destination: &Path,
) -> Result<(), String> {
    let (file, source) = document.keep().map_err(|e| e.to_string())?;
    drop(file);
    if let Err(error) = bind_project(dir, &source) {
        std::fs::remove_file(&source).map_err(|e| format!("{error}; {}: {e}", source.display()))?;
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&source, destination) {
        let receipt = dir.join(WORK).join(JOURNAL).join("prepared");
        std::fs::remove_file(&receipt).map_err(|e| format!("{error}; {}: {e}", receipt.display()))?;
        std::fs::remove_file(&source).map_err(|e| format!("{error}; {}: {e}", source.display()))?;
        return Err(error.to_string());
    }
    Ok(())
}

fn committed_project(journal: &Path) -> Result<bool, String> {
    let committed = journal.join("committed");
    if regular(&committed)? {
        return Ok(true);
    }
    let prepared = journal.join("prepared");
    let staged = regular(&prepared)?;
    let path = if staged { prepared } else { journal.join("project") };
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return regular(&committed),
        Err(e) => return Err(e.to_string()),
    };
    let document: PathBuf = serde_json::from_reader(file).map_err(|e| e.to_string())?;
    // A same-volume rename consumes the private source exactly when the
    // document becomes public. Moving or deleting the project cannot undo
    // this observation. Older journals recorded the destination instead.
    let saved = if staged {
        !regular(&document)?
    } else {
        regular(&document)?
    };
    if !saved {
        return regular(&committed);
    }
    // A consumed private source is already conclusive. Promotion only
    // shortens recovery; it must not turn a sharing violation into rollback.
    match std::fs::rename(&path, &committed) {
        Ok(()) => Ok(true),
        Err(_) if regular(&committed)? => Ok(true),
        Err(e) if staged => {
            tracing::warn!("journal confirmation deferred: {e}");
            Ok(true)
        }
        Err(e) => Err(format!("{}: {e}", committed.display())),
    }
}

// Called with the archive lock. Move interrupted names into the normal
// quarantine before retiring the shared record, so other imports can proceed.
pub(super) fn recover_publication(dir: &Path) -> Result<(), String> {
    let work = dir.join(WORK);
    let journal = work.join(JOURNAL);
    if !journal.try_exists().map_err(|e| e.to_string())? {
        return Ok(());
    }
    let _gate = project_publication(dir)?;
    if !committed_project(&journal)? {
        for entry in std::fs::read_dir(&journal).map_err(|e| e.to_string())? {
            let file = entry.map_err(|e| e.to_string())?.file_name();
            if Path::new(&file).extension().is_none_or(|ext| ext != "pending") {
                continue;
            }
            let path = work.join(file);
            let name = path.file_stem().and_then(|s| s.to_str()).ok_or(CHANGED)?;
            if check_name(name)? != name {
                return Err(CHANGED.into());
            }
            // A partial rollback may already have removed this entire bundle.
            let mut remains = false;
            for ext in AUDIO_EXTS.into_iter().chain(PHOTO_EXTS).chain(["json", "words.json", "txt", "lab"]) {
                if regular(&dir.join(format!("{name}.{ext}")))? {
                    remains = true;
                    break;
                }
            }
            let marker = if regular(&path)? {
                std::fs::File::options().read(true).write(true).open(&path)
            } else if remains {
                std::fs::File::create_new(&path)
            } else {
                continue;
            }.map_err(|e| e.to_string())?;
            marker.try_lock().map_err(|_| CHANGED)?;
            marker.set_len(u64::from(remains)).and_then(|_| marker.sync_all()).map_err(|e| e.to_string())?;
        }
    }
    let stage = tempfile::tempdir_in(&work).map_err(|e| e.to_string())?;
    std::fs::rename(&journal, stage.path().join("retired")).map_err(|e| e.to_string())
}

fn check_pending(dir: &Path, name: &str) -> Result<Option<std::fs::File>, String> {
    namespace::access(dir, name)?;
    let visible = marker(dir, name)?;
    if dir.join(WORK).try_exists().map_err(|e| e.to_string())? {
        if let Some(parent) = variant_parent(dir, name)? {
            namespace::access(dir, &parent)?;
            marker(dir, &parent)?;
        }
    }
    Ok(visible)
}

pub(super) fn marker(dir: &Path, name: &str) -> Result<Option<std::fs::File>, String> {
    let path = dir.join(WORK).join(format!("{name}.pending"));
    let marker = match std::fs::File::open(&path) {
        Ok(file) => {
            // Avoid contending with the marker transition for a name which
            // is already known to be provisional. Recheck under the lock.
            if file.metadata().map_err(|e| e.to_string())?.len() != 0 {
                return Err(CHANGED.into());
            }
            let guard = try_shared(file, &path)?;
            if guard.metadata().map_err(|e| e.to_string())?.len() != 0 {
                return Err(CHANGED.into());
            }
            Some(guard)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let journal = dir.join(WORK).join(JOURNAL);
    if journal.join(format!("{name}.pending")).try_exists().map_err(|e| e.to_string())?
        && !committed_project(&journal)? {
        return Err(CHANGED.into());
    }
    Ok(marker)
}

pub const GENDERS: [&str; 3] = ["", "female", "male"];
pub const AGES: [&str; 5] = ["", "child", "teen", "adult", "senior"];
pub const CONSENTS: [&str; 4] = ["", "own", "permitted", "public"];
pub const KINDS: [&str; 3] = ["clone", "preset", "design"];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct VoiceCard {
    pub gender: String,
    pub age: String,
    pub lang: String,
    pub tags: Vec<String>,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_revision: Option<String>,
    pub consent: String,
    pub favorite: bool,
    pub kind: String,
    pub transcript_auto: bool,
    pub cleaned: bool,
    /// The voice this one is a variant of (a performance of the same character: angry, whispering); empty — its own.
    pub variant_of: String,
    /// The variant's name, shown where a block picks it.
    pub variant: String,
    /// What the voice may be used for: an SPDX id such as CC-BY-4.0, or the terms in words.
    pub license: String,
    /// A long reference gives each new take its next good piece instead of always the best one.
    pub rotate: bool,
    /// The name its source gives the voice (the cloud catalogue's «Алана Хасанова»), shown instead of the file's.
    pub display: String,
    /// Who the voice is, as its source describes it (the cloud catalogue's line).
    pub description: String,
    /// The speaker's year of birth and the recording's length in seconds, as its source gives them.
    pub birth_year: Option<u32>,
    pub duration_s: Option<f64>,
    /// The reference's loudness, LUFS, measured when its sound last changed (None: not measured yet).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lufs: Option<f64>,
}

impl Default for VoiceCard {
    fn default() -> Self {
        VoiceCard {
            gender: String::new(),
            age: String::new(),
            lang: String::new(),
            tags: Vec::new(),
            source: String::new(),
            source_revision: None,
            consent: String::new(),
            favorite: false,
            kind: "clone".into(),
            transcript_auto: false,
            cleaned: false,
            variant_of: String::new(),
            variant: String::new(),
            license: String::new(),
            rotate: false,
            display: String::new(),
            description: String::new(),
            birth_year: None,
            duration_s: None,
            lufs: None,
        }
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct Voice {
    pub name: String,
    pub audio: String,
    pub size: u64,
    pub transcript: Option<String>,
    pub photo: Option<String>,
    pub original: bool,
    /// Its reference is measured quieter than `QUIET_LUFS`: its clones would come out quiet.
    pub quiet: bool,
    pub card: VoiceCard,
}

/// Имя голоса, безопасное для файла: буквы, цифры, пробел, `-`, `_`, до 48 знаков.
pub fn sanitize(s: &str) -> String {
    let n: String = s.chars().filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-' || *c == '_').take(48).collect();
    n.trim().to_string()
}

/// Имя голоса, как оно лежит в папке: ровно то, что показал список. Разделитель пути, диск Windows (`D:`, который
/// `Path::join` считает путём и выбрасывает папку голосов), управляющие символы и `..` не пропускаем — имя
/// превращается в путь файла, — а скобки, дефисы и любые буквы имени файла остаются как есть.
pub fn check_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty()
        || n == "."
        || n == ".."
        || n.contains('/')
        || n.contains('\\')
        || n.contains(':')
        || n.chars().any(char::is_control)
    {
        return Err(t!("voices-bad-name"));
    }
    Ok(n.to_string())
}

fn with_ext(dir: &Path, name: &str, exts: &[&str]) -> Option<(PathBuf, String)> {
    exts.iter().map(|e| (dir.join(format!("{name}.{e}")), e.to_string())).find(|(p, _)| p.is_file())
}

pub fn audio_path(dir: &Path, name: &str) -> Option<PathBuf> {
    namespace::access(dir, name).ok()?;
    with_ext(dir, name, &AUDIO_EXTS).map(|(p, _)| p)
}

pub fn photo_path(dir: &Path, name: &str) -> Option<PathBuf> {
    namespace::access(dir, name).ok()?;
    with_ext(dir, name, &PHOTO_EXTS).map(|(p, _)| p)
}

pub fn original_path(dir: &Path, name: &str) -> Option<PathBuf> {
    namespace::access(dir, name).ok()?;
    with_ext(&dir.join(ORIGINALS), name, &AUDIO_EXTS).map(|(p, _)| p)
}

const LANG_WORDS: [(&str, &str); 11] = [
    ("arabic", "ar"), ("chinese", "zh"), ("english", "en"), ("french", "fr"), ("german", "de"), ("italian", "it"),
    ("japanese", "ja"), ("korean", "ko"), ("portuguese", "pt"), ("russian", "ru"), ("spanish", "es"),
];

fn gender_word(w: &str) -> Option<&'static str> {
    match w.to_ascii_lowercase().trim_end_matches(|c: char| c.is_ascii_digit()) {
        "female" | "famale" => Some("female"),
        "male" => Some("male"),
        _ => None,
    }
}

/// Карточка по имени из войспака: `RU_Female_…` (регистр любой, бывает и `Famale`) и `English_Female2` — язык и пол.
pub fn guess_card(name: &str) -> VoiceCard {
    let mut card = VoiceCard::default();
    let parts: Vec<&str> = name.splitn(3, '_').collect();
    if parts.len() == 3 && parts[0].len() == 2 && parts[0].chars().all(|c| c.is_ascii_alphabetic()) {
        if let Some(g) = gender_word(parts[1]) {
            card.lang = parts[0].to_ascii_lowercase();
            card.gender = g.into();
            card.source = "pack".into();
        }
    } else if parts.len() == 2 {
        let lang = LANG_WORDS.iter().find(|(w, _)| parts[0].eq_ignore_ascii_case(w)).map(|(_, c)| *c);
        if let (Some(lang), Some(g)) = (lang, gender_word(parts[1])) {
            card.lang = lang.into();
            card.gender = g.into();
            card.source = "pack".into();
        }
    }
    card
}

pub fn read_card(dir: &Path, name: &str) -> Result<VoiceCard, String> {
    namespace::access(dir, name)?;
    stored_card(dir, name)
}

pub(super) fn variant_parent(dir: &Path, name: &str) -> Result<Option<String>, String> {
    Ok(card_or_timings(dir, name)?.map(|card| card.variant_of).filter(|parent| !parent.is_empty()))
}

fn stored_card(dir: &Path, name: &str) -> Result<VoiceCard, String> {
    card_or_timings(dir, name)?.ok_or_else(|| format!("{name}: ambiguous voice sidecar"))
}

fn card_or_timings(dir: &Path, name: &str) -> Result<Option<VoiceCard>, String> {
    let p = dir.join(format!("{name}.json"));
    match super::snapshot::sidecar_bytes(&p)? {
        // A.words.json can be A's timing array or the card of a voice named A.words.
        // Keep both stems visible to slot checks even when they share this path.
        Some(bytes) if name.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("words"))
            && bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'[') => {
            serde_json::from_slice::<Vec<Word>>(&bytes).map_err(|e| format!("{}: {e}", p.display()))?;
            Ok(None)
        }
        Some(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| format!("{}: {e}", p.display())),
        None => Ok(Some(guess_card(name))),
    }
}

pub fn write_card(dir: &Path, name: &str, card: &VoiceCard) -> Result<(), String> {
    let _writers = namespace::direct(dir, [name, &card.variant_of].into_iter().filter(|n| !n.is_empty()))?;
    let _namespace = mutation_guards(dir, &[])?;
    namespace::ownership(dir, name)?;
    let _visible = check_pending(dir, name)?;
    let _parent = (!card.variant_of.is_empty()).then(|| check_pending(dir, &card.variant_of)).transpose()?;
    let _moves = (!_namespace.is_empty()).then(|| read_lock(dir, BUNDLE_MOVES)).transpose()?;
    let text = serde_json::to_string_pretty(card).map_err(|e| e.to_string())?;
    write_atomic(&dir.join(format!("{name}.json")), text.as_bytes())
}

pub(crate) fn publish_card(dir: &Path, name: &str, card: &VoiceCard) -> Result<(), String> {
    let _recording = if card.source == "mic" && card.consent == "own" && dir.join(format!("{name}.wav")).is_file() {
        let guard = recording_access(dir)?;
        if !regular(&dir.join(format!("{name}.wav")))? {
            return Err(CHANGED.into());
        }
        Some(guard)
    } else {
        None
    };
    write_card(dir, name, card)
}

fn one_of(field: &str, value: &Value, allowed: &[&str]) -> Result<String, String> {
    let v = value.as_str().ok_or_else(|| format!("{field} must be a string"))?;
    if allowed.contains(&v) {
        Ok(v.to_string())
    } else {
        Err(format!("{field} must be one of: {}", allowed.iter().filter(|a| !a.is_empty()).cloned().collect::<Vec<_>>().join(", ")))
    }
}

/// Поля карточки, которые меняет пользователь: незнакомое поле или значение — ошибка, а не тихий пропуск.
pub fn apply_patch(card: &mut VoiceCard, patch: &Value) -> Result<(), String> {
    let obj = patch.as_object().ok_or("the card change must be an object")?;
    for (k, v) in obj {
        match k.as_str() {
            "gender" => card.gender = one_of(k, v, &GENDERS)?,
            "age" => card.age = one_of(k, v, &AGES)?,
            "consent" => card.consent = one_of(k, v, &CONSENTS)?,
            "kind" => card.kind = one_of(k, v, &KINDS)?,
            "lang" => {
                let l = v.as_str().ok_or("lang must be a string")?.trim().to_ascii_lowercase();
                if !(l.is_empty() || (2..=3).contains(&l.len()) && l.chars().all(|c| c.is_ascii_lowercase())) {
                    return Err("lang must be a language code such as ru or en".into());
                }
                card.lang = l;
            }
            "source" => card.source = v.as_str().ok_or("source must be a string")?.trim().chars().take(200).collect(),
            "favorite" => card.favorite = v.as_bool().ok_or("favorite must be true or false")?,
            "variant_of" => card.variant_of = v.as_str().ok_or("variant_of must be a voice name")?.trim().chars().take(200).collect(),
            "variant" => card.variant = v.as_str().ok_or("variant must be a string")?.trim().chars().take(32).collect(),
            "rotate" => card.rotate = v.as_bool().ok_or("rotate must be true or false")?,
            "license" => card.license = v.as_str().ok_or("license must be a string")?.trim().chars().take(120).collect(),
            "tags" => {
                let arr = v.as_array().ok_or("tags must be a list")?;
                let mut tags: Vec<String> = Vec::new();
                for t in arr {
                    let t = t.as_str().ok_or("every tag must be a string")?.trim().to_lowercase();
                    if !t.is_empty() && !tags.contains(&t) {
                        tags.push(t.chars().take(32).collect());
                    }
                }
                card.tags = tags;
            }
            other => return Err(format!("unknown card field: {other}")),
        }
    }
    Ok(())
}

/// Транскрипт рефа: `<имя>.txt`, а у голосов войспака бывает и `<имя>.MP3.txt` и `<имя>.lab`.
fn transcript_paths<'a>(dir: &'a Path, name: &'a str) -> impl Iterator<Item = PathBuf> + 'a {
    let direct = std::iter::once(dir.join(format!("{name}.txt")));
    let doubled = AUDIO_EXTS.iter().flat_map(move |e| [
        dir.join(format!("{name}.{e}.txt")),
        dir.join(format!("{name}.{}.txt", e.to_ascii_uppercase())),
    ]);
    let lab = std::iter::once(dir.join(format!("{name}.lab")));
    direct.chain(doubled).chain(lab)
}

// Successful lookups of both spellings do not prove that there are two entries.
// Prefer exact names so that distinct files (including hard links) move independently.
fn resolve_transcript_entries(candidates: &[PathBuf], entries: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::new();
    for candidate in candidates {
        let actual = if entries.contains(candidate) {
            candidate
        } else {
            let mut aliases = entries.iter().filter(|p| p.as_os_str().eq_ignore_ascii_case(candidate.as_os_str()));
            let entry = aliases.next().ok_or(CHANGED)?;
            if aliases.next().is_some() {
                return Err(format!("{}: ambiguous transcript", candidate.display()));
            }
            entry
        };
        if !paths.contains(actual) {
            paths.push(actual.clone());
        }
    }
    Ok(paths)
}

pub(super) fn transcript_files(dir: &Path, name: &str) -> Result<Vec<PathBuf>, String> {
    let mut candidates = Vec::new();
    for path in transcript_paths(dir, name) {
        if regular(&path)? {
            candidates.push(path);
        }
    }
    if !candidates.windows(2).any(|pair| pair[0].as_os_str().eq_ignore_ascii_case(pair[1].as_os_str())) {
        return Ok(candidates);
    }
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        if candidates.iter().any(|p| p.as_os_str().eq_ignore_ascii_case(path.as_os_str())) {
            entries.push(path);
        }
    }
    resolve_transcript_entries(&candidates, &entries)
}

pub fn read_transcript(dir: &Path, name: &str) -> Option<String> {
    super::snapshot::transcript(dir, name).unwrap_or_else(|error| {
        tracing::warn!("voice transcript lookup failed: {error}");
        None
    })
}

pub(super) fn audio_revision(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    recording_digest(&file, path)
}

pub(super) fn recording_digest(file: &std::fs::File, path: &Path) -> Result<String, String> {
    let mut hash = blake3::Hasher::new();
    hash.update_reader(file).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(hash.finalize().to_hex().to_string())
}

pub(super) fn voice_revision(dir: &Path, name: &str) -> Result<String, String> {
    let _view = collection_view(dir)?;
    read_published(dir, name, || installed_revision(dir, name))
}

pub(super) fn voice_revision_readonly(dir: &Path, name: &str) -> Result<String, String> {
    namespace::access(dir, name)?;
    Ok(transaction::revisions(dir, name)?.0)
}

pub(super) fn installed_revision(dir: &Path, name: &str) -> Result<String, String> {
    Ok(bundle_revisions(dir, name)?.0)
}

pub(super) fn bundle_revisions(dir: &Path, name: &str) -> Result<(String, String), String> {
    transaction::revisions(dir, name)
}

pub(super) fn versioned(dir: &Path, name: &str) -> Result<Value, String> {
    let (revision, audio) = bundle_revisions(dir, name)?;
    let mut voice = serde_json::to_value(read_bundle(dir, name)?).map_err(|e| e.to_string())?;
    voice["revision"] = Value::String(revision);
    voice["audio_revision"] = Value::String(audio);
    Ok(voice)
}

pub(super) fn pin_download(dir: &Path, name: &str, include_card: bool) -> Result<impl FnOnce() -> Result<(), String>, String> {
    let mut pins = Vec::new();
    let receipt = dir.join(WORK).join(format!("{name}.snapshot"));
    for path in AUDIO_EXTS.into_iter().chain(["txt", "words.json"]).chain(include_card.then_some("json"))
        .map(|ext| dir.join(format!("{name}.{ext}"))).chain([receipt]) {
        let proof = regular(&path)?.then(|| InstallFile::open(&path)).transpose()?;
        pins.push((path, proof));
    }
    Ok(move || {
        for (path, proof) in pins {
            if let Some(owner) = proof {
                owner.verify(&path)?;
            } else if regular(&path)? {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    })
}

// Word timings are derived locally, not part of the downloaded set. A missing transcript
// and an empty transcript must produce different receipts.
fn download_receipt(dir: &Path, name: &str, files: &[String]) -> Result<Vec<u8>, String> {
    let words = format!("{name}.words.json");
    let mut hashes = std::collections::BTreeMap::new();
    for file in files {
        if file == &words {
            continue;
        }
        let path = dir.join(file);
        let digest = crate::setup::sha256_file(&path, &|| false)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .ok_or_else(|| format!("{}: SHA-256 cancelled", path.display()))?;
        hashes.insert(file, digest);
    }
    serde_json::to_vec(&hashes).map_err(|e| e.to_string())
}

pub(super) fn install_error(dir: &Path, error: String) -> String {
    if error.contains("; recovery:") || error.contains(dir.to_string_lossy().as_ref()) {
        tracing::error!("voice installation: {error}");
        return t!("voice-source-changed");
    }
    error
}

pub(super) struct InstallFile {
    handle: std::fs::File,
    digest: String,
}

impl InstallFile {
    pub(super) fn open(path: &Path) -> Result<Self, String> {
        if !regular(path)? {
            return Err(CHANGED.into());
        }
        let handle = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let digest = recording_digest(&handle, path)?;
        Ok(Self { handle, digest })
    }

    fn verify(&self, path: &Path) -> Result<(), String> {
        let current = Self::open(path)?;
        if current.digest != self.digest || file_key(&current.handle)? != file_key(&self.handle)? {
            return Err(format!("{}: {CHANGED}", path.display()));
        }
        Ok(())
    }
}

#[cfg(unix)]
fn file_key(file: &std::fs::File) -> Result<(u64, u64), String> {
    super::unix_identity(file).map(|(dev, ino, _)| (dev, ino)).map_err(|e| e.to_string())
}

#[cfg(windows)]
fn file_key(file: &std::fs::File) -> Result<(u64, u64), String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is borrowed for the call and info is writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok((info.dwVolumeSerialNumber.into(), (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow)))
}

pub(super) fn move_install(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::MoveFileW;
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        // SAFETY: both terminated path buffers live through the non-replacing move.
        if unsafe { MoveFileW(wide(from).as_ptr(), wide(to).as_ptr()) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
        let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
        // SAFETY: the terminated paths live through the non-replacing rename.
        if unsafe { libc::renameat2(libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), libc::RENAME_NOREPLACE) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        std::fs::hard_link(from, to)?;
        std::fs::remove_file(from)
    }
}

fn publish_install(
    stage: tempfile::TempDir,
    moves: impl IntoIterator<Item = (PathBuf, PathBuf)>,
    move_file: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    verify: impl Fn(bool) -> Result<(), String>,
) -> Result<(), String> {
    publish_owned(stage, moves, move_file, || verify(false), || verify(true))
}

fn publish_owned<T>(
    stage: tempfile::TempDir,
    moves: impl IntoIterator<Item = (PathBuf, PathBuf)>,
    mut move_file: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    before: impl FnOnce() -> Result<(), String>,
    finish: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let moves: Vec<_> = moves.into_iter().collect();
    let mut owners = std::collections::BTreeMap::new();
    for (from, _) in &moves {
        if owners.insert(from.clone(), InstallFile::open(from)?).is_some() {
            return Err(CHANGED.into());
        }
    }
    before()?;
    // The same callback runs in reverse on rollback. A path is not proof of ownership.
    let owners = std::rc::Rc::new(std::cell::RefCell::new(owners));
    let final_owners = owners.clone();
    transaction::publish(stage, moves, move |from, to| {
        let mut live = owners.borrow_mut();
        let owner = live.get(from).ok_or_else(|| std::io::Error::other(CHANGED))?;
        owner.verify(from).map_err(std::io::Error::other)?;
        if let Some(known) = live.get(to) {
            known.verify(to).map_err(std::io::Error::other)?;
        } else if regular(to).map_err(std::io::Error::other)? {
            return Err(std::io::Error::other(CHANGED));
        }
        move_file(from, to)?;
        let owner = live.remove(from).expect("verified source");
        live.insert(to.to_owned(), owner);
        Ok(())
    }, move || {
        for (path, owner) in final_owners.borrow().iter() {
            owner.verify(path)?;
        }
        finish()
    })
}

pub(super) fn publish_pack(
    dir: &Path, stage: tempfile::TempDir, manifest: &[(&str, u64, &str)],
    reused: &std::collections::BTreeMap<&str, InstallFile>,
) -> Result<(), String> {
    use std::collections::{BTreeMap, BTreeSet};
    let mut groups = BTreeMap::<&str, BTreeSet<String>>::new();
    let mut moves = Vec::new();
    for &(file, _, _) in manifest {
        let (name, ext) = file.rsplit_once('.').ok_or(CHANGED)?;
        let ext = ext.to_ascii_lowercase();
        if check_name(name)? != name || !super::checked_zip::safe_name(file)
            || !(AUDIO_EXTS.contains(&ext.as_str()) || matches!(ext.as_str(), "txt" | "lab"))
            || !groups.entry(name).or_default().insert(file.to_owned()) {
            return Err(CHANGED.into());
        }
        if !reused.contains_key(file) {
            moves.push((stage.path().join(file), dir.join(file)));
        }
    }
    let audio = |path: &Path| path.extension().and_then(|s| s.to_str())
        .is_some_and(|ext| AUDIO_EXTS.contains(&ext.to_ascii_lowercase().as_str()));
    let mut reserved = BTreeSet::new();
    for name in groups.keys() {
        let keys: BTreeSet<_> = namespace::keys(name).collect();
        if !reserved.is_disjoint(&keys) {
            return Err(CHANGED.into());
        }
        reserved.extend(keys);
    }
    if groups.is_empty() || moves.len() + reused.len() != manifest.len() || groups.values().any(|files| {
        files.len() != 2 || files.iter().filter(|file| audio(Path::new(file))).count() != 1
    }) {
        return Err(CHANGED.into());
    }
    let _writers = namespace::writers(dir, groups.keys().copied())?;
    let _namespace = namespace_access(dir)?;
    let _moves = read_lock(dir, BUNDLE_MOVES)?;
    let _locks = groups.keys().map(|name| lock(dir, name)).collect::<Result<Vec<_>, _>>()?;
    let pending = stage.path().to_owned();
    moves.sort_by_key(|(_, path)| audio(path));
    publish_install(stage, moves, move_install, |installed| {
        let (occupied, _) = occupied_names(dir)?;
        for (&name, files) in &groups {
            check_pending(dir, name)?;
            namespace::check_family_pending(dir, name)?;
            let expected: BTreeSet<_> = files.iter().filter(|file| installed || reused.contains_key(file.as_str())).cloned().collect();
            if namespace::family_files(dir, name)? != expected
                || (expected.is_empty() && namespace::keys(name).any(|key| occupied.contains(&key)))
                || regular(&dir.join(WORK).join(format!("{name}.snapshot")))? {
                return Err(CHANGED.into());
            }
        }
        for &(file, size, digest) in manifest {
            let root = if !installed && !reused.contains_key(file) { pending.as_path() } else { dir };
            let path = root.join(file);
            if let Some(owner) = reused.get(file) {
                owner.verify(&path)?;
            }
            if !regular(&path)? || path.metadata().map_err(|e| e.to_string())?.len() != size
                || crate::setup::sha256_file(&path, &|| false).map_err(|e| e.to_string())?.as_deref() != Some(digest) {
                return Err(format!("{file}: {CHANGED}"));
            }
        }
        Ok(())
    })
}

pub(super) fn publish_download(
    dir: &Path,
    name: &str,
    stage: tempfile::TempDir,
    incoming: &[String],
    mut move_file: impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), String> {
    let _writers = namespace::writers(dir, [name])?;
    let _namespace = namespace_access(dir)?;
    let _moves = read_lock(dir, BUNDLE_MOVES)?;
    let _visible = check_pending(dir, name)?;
    namespace::check_family_pending(dir, name)?;
    let family = namespace::family_files(dir, name)?;
    transaction::check_slots(dir, name)?;
    let conflict = || format!("refusing to replace a local voice or its edits: {name}");
    let mut next = std::collections::BTreeSet::new();
    let mut audio_count = 0;
    for file in incoming {
        let (stem, ext) = file.rsplit_once('.').ok_or(CHANGED)?;
        if stem != name || !next.insert(file.clone()) || !regular(&stage.path().join(file))? {
            return Err(conflict());
        }
        if AUDIO_EXTS.contains(&ext) {
            audio_count += 1;
        } else if !matches!(ext, "txt" | "json") {
            return Err(conflict());
        }
    }
    if audio_count != 1 || namespace::family_files(stage.path(), name)? != next {
        return Err(conflict());
    }
    if next.contains(&format!("{name}.json")) {
        let card = read_card(stage.path(), name)?;
        if !card.variant_of.is_empty() || !card.variant.is_empty() {
            return Err(conflict());
        }
    }
    if audio_path(dir, name).is_none() {
        namespace::vacant(dir, name).map_err(|e| if e == CHANGED { conflict() } else { e })?;
    }
    // A doubled transcript could also be the direct transcript of another voice.
    for path in transcript_paths(dir, name).skip(1) {
        if regular(&path)? {
            return Err(conflict());
        }
    }
    let mut previous = Vec::new();
    for ext in AUDIO_EXTS.into_iter().chain(["txt", "words.json", "json"]) {
        let file = format!("{name}.{ext}");
        if regular(&dir.join(&file))? {
            if AUDIO_EXTS.contains(&ext) && !previous.is_empty() {
                return Err(conflict());
            }
            // This path is also the card of a voice literally named "<name>.words".
            if ext == "words.json" && (audio_path(dir, &format!("{name}.words")).is_some() || read_words(dir, name).is_none()) {
                return Err(conflict());
            }
            previous.push(file);
        }
    }
    let receipt = dir.join(WORK).join(format!("{name}.snapshot"));
    let has_receipt = regular(&receipt)?;
    for file in family.difference(&previous.iter().cloned().collect()) {
        if !PHOTO_EXTS.iter().any(|ext| file.eq_ignore_ascii_case(&format!("{name}.{ext}"))) {
            return Err(conflict());
        }
        next.insert(file.clone());
    }
    if previous.is_empty() && has_receipt {
        return Err(conflict());
    }
    let pending = stage.path().to_path_buf();
    let next_receipt = download_receipt(&pending, name, incoming)?;
    let prior_revision = audio_path(dir, name).map(|_| installed_revision(dir, name)).transpose()?;
    let proof = has_receipt.then(|| std::fs::read(&receipt).map_err(|e| format!("{}: {e}", receipt.display()))).transpose()?;
    if !previous.is_empty() {
        let card_file = format!("{name}.json");
        let current = download_receipt(dir, name, &previous)?;
        if !previous.contains(&card_file) || !incoming.contains(&card_file) {
            // A cardless legacy fetch can be repeated, but cannot establish ownership of different bytes.
            if previous.len() == incoming.len() && current == next_receipt
                && proof.as_ref().is_none_or(|bytes| *bytes == current) {
                return Ok(());
            }
            return Err(conflict());
        }
        if proof.as_ref() != Some(&current) {
            return Err(conflict());
        }
        let old = read_card(dir, name)?;
        let new = read_card(stage.path(), name)?;
        if !old.source_revision.as_deref().is_some_and(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            || old.source != new.source || old.cleaned || old.kind != "clone" || !old.variant_of.is_empty() || !old.variant.is_empty()
            || old.favorite != new.favorite || old.tags != new.tags || old.rotate != new.rotate
            || old.license != new.license || old.consent != new.consent
        {
            return Err(conflict());
        }
    }

    let staged_receipt = pending.join("receipt");
    std::fs::write(&staged_receipt, &next_receipt).map_err(|e| format!("{}: {e}", staged_receipt.display()))?;
    let backup = pending.join("previous");
    std::fs::create_dir(&backup).map_err(|e| format!("{}: {e}", backup.display()))?;
    let save = previous.iter().map(|file| (dir.join(file), backup.join(file)))
        .chain(has_receipt.then(|| (receipt.clone(), backup.join("receipt"))));
    let install = std::iter::once((staged_receipt, receipt.clone()))
        .chain(incoming.iter().map(|file| (pending.join(file), dir.join(file))));
    publish_install(stage, save.chain(install), &mut move_file, |installed| {
        check_pending(dir, name)?;
        namespace::check_family_pending(dir, name)?;
        let expected = if installed { &next } else { &family };
        if &namespace::family_files(dir, name)? != expected {
            return Err(conflict());
        }
        let root = if installed { dir } else { &pending };
        if download_receipt(root, name, incoming)? != next_receipt {
            return Err(conflict());
        }
        let expected_proof = if installed { Some(&next_receipt) } else { proof.as_ref() };
        if regular(&receipt)? != expected_proof.is_some() {
            return Err(conflict());
        }
        if let Some(bytes) = expected_proof {
            if std::fs::read(&receipt).map_err(|e| e.to_string())? != *bytes {
                return Err(conflict());
            }
        }
        if !installed && (audio_path(dir, name).map(|_| installed_revision(dir, name)).transpose()? != prior_revision
            || (has_receipt && proof.as_ref() != Some(&download_receipt(dir, name, &previous)?))) {
            return Err(conflict());
        }
        Ok(())
    })
}

pub(super) fn commit_transcript(
    dir: &Path, name: &str, expected: &str, text: &str, words: Option<&[Word]>, automatic: bool,
) -> Result<(), String> {
    save_transcript(dir, name, expected, text, words, automatic).map(|_| ())
}

fn card_for_edit(dir: &Path, name: &str, expected: &str) -> Result<VoiceCard, String> {
    let _read = read_lock(dir, name)?;
    if voice_revision(dir, name)? != expected {
        return Err(CHANGED.into());
    }
    read_card(dir, name)
}

pub(super) fn save_transcript(
    dir: &Path, name: &str, expected: &str, text: &str, words: Option<&[Word]>, automatic: bool,
) -> Result<Value, String> {
    let tx = Transaction::new(dir, name, expected)?;
    let mut card = card_for_edit(dir, name, expected)?;
    let text = text.trim();
    card.transcript_auto = automatic && !text.is_empty();
    write_card(&tx.next, name, &card)?;
    if !text.is_empty() {
        write_transcript(&tx.next, name, text)?;
        if let Some(words) = words.filter(|w| !w.is_empty()) {
            write_words(&tx.next, name, words)?;
        }
    }
    tx.commit_edit(name, Change::Transcript)
}

pub(super) fn commit_words(dir: &Path, name: &str, expected: &str, words: &[Word]) -> Result<(), String> {
    let tx = Transaction::new(dir, name, expected)?;
    write_words(&tx.next, name, words)?;
    tx.commit_edit(name, Change::Words).map(|_| ())
}

pub(super) fn patch_card(dir: &Path, name: &str, expected: &str, patch: &Value) -> Result<Value, String> {
    let _moves = edit_access(dir)?;
    let _visible = check_pending(dir, name)?;
    let tx = Transaction::new(dir, name, expected)?;
    let mut card = card_for_edit(dir, name, expected)?;
    apply_patch(&mut card, patch)?;
    let _writers = namespace::writers(dir, [name, &card.variant_of].into_iter().filter(|n| !n.is_empty()))?;
    let _parent = (!card.variant_of.is_empty() && card.variant_of != name)
        .then(|| read_lock(dir, &card.variant_of)).transpose()?;
    write_card(&tx.next, name, &card)?;
    tx.commit_checked(Change::Card, move_install, || {
        namespace::ownership(dir, name)?;
        check_variant(dir, name, &card)
    })
}

pub fn write_transcript(dir: &Path, name: &str, text: &str) -> Result<(), String> {
    let _writers = namespace::direct(dir, [name])?;
    namespace::ownership(dir, name)?;
    let _namespace = mutation_guards(dir, &[])?;
    let _visible = check_pending(dir, name)?;
    let p = dir.join(format!("{name}.txt"));
    let text = text.trim();
    if text.is_empty() {
        transaction::check_slots(dir, name)?;
        for p in transcript_files(dir, name)?.into_iter().chain(std::iter::once(dir.join(format!("{name}.words.json")))) {
            match std::fs::remove_file(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{}: {e}", p.display())),
                _ => {}
            }
        }
        return Ok(());
    }
    write_atomic(&p, text.as_bytes())
}

pub fn get(dir: &Path, name: &str) -> Result<Voice, String> {
    let _view = collection_view(dir)?;
    read_published(dir, name, || read_bundle(dir, name))
}

pub(super) fn read_published<T>(dir: &Path, name: &str, read: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let visible = check_pending(dir, name)?;
    let result = read();
    // Unmarked names can be deleted and reused. Even successful rollback
    // leaves its marker, so never return a read that straddles its creation.
    if visible.is_none() && check_pending(dir, name)?.is_some() {
        return Err(CHANGED.into());
    }
    result
}

fn read_bundle(dir: &Path, name: &str) -> Result<Voice, String> {
    let (audio, ext) = with_ext(dir, name, &AUDIO_EXTS).ok_or_else(|| format!("no voice named {name}"))?;
    let (size, card, transcript) = super::snapshot::summary(dir, name, &audio)?;
    Ok(Voice {
        name: name.to_string(),
        audio: ext,
        size,
        transcript,
        photo: with_ext(dir, name, &PHOTO_EXTS).map(|(_, e)| e),
        original: original_path(dir, name).is_some(),
        quiet: card.lufs.is_some_and(|l| l < QUIET_LUFS),
        card,
    })
}

/// Все голоса папки по имени; голос с испорченной карточкой попадает в `broken` с причиной.
pub fn list(dir: &Path) -> (Vec<Voice>, Vec<(String, String)>) {
    let view = match collection_view(dir) {
        Ok(view) => view,
        Err(error) => return (Vec::new(), vec![(dir.display().to_string(), error)]),
    };
    let snapshot = list_visible(dir);
    if view.is_none() {
        // A first import can create the gate during enumeration. In that case
        // the unguarded snapshot may straddle publication; take it again.
        match collection_view(dir) {
            Ok(Some(_guard)) => return list_visible(dir),
            Ok(None) => {}
            Err(error) => return (Vec::new(), vec![(dir.display().to_string(), error)]),
        }
    }
    snapshot
}

fn list_visible(dir: &Path) -> (Vec<Voice>, Vec<(String, String)>) {
    let mut names = std::collections::BTreeMap::new();
    match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return (Vec::new(), vec![(dir.display().to_string(), e.to_string())]),
        Ok(rd) => for entry in rd {
            let e = match entry {
                Ok(entry) => entry,
                Err(e) => return (Vec::new(), vec![(dir.display().to_string(), e.to_string())]),
            };
            let p = e.path();
            let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
            if p.is_file() && AUDIO_EXTS.contains(&ext.as_str()) {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()).filter(|s| !s.starts_with('.')) {
                    names.insert(stem.to_string(), p);
                }
            }
        }
    }
    let mut voices = Vec::new();
    let mut broken = Vec::new();
    for (n, enumerated) in names {
        match read_published(dir, &n, || {
            if audio_path(dir, &n).is_none() && !enumerated.try_exists().map_err(|e| e.to_string())? {
                return Err(CHANGED.into());
            }
            read_bundle(dir, &n)
        }) {
            Ok(v) => voices.push(v),
            Err(error) if error == CHANGED => continue,
            Err(e) => broken.push((n, e)),
        }
    }
    (voices, broken)
}

/// The library voice a project gets when its engine speaks only library voices and none is chosen, as the window
/// offers it: one of `lang` when there is one, else any (a cloning engine speaks another language in it too); one with
/// its reference text first when the engine `needs_text` (a voice without it is heard before voicing); favourites
/// first, then the voices of packs.
pub fn default_voice(dir: &Path, lang: &str, needs_text: bool) -> Option<String> {
    let voices = list(dir).0;
    let own = |v: &&Voice| v.card.kind != "preset";
    let rank = |v: &&Voice| {
        let same_lang = lang.is_empty() || lang == "auto" || v.card.lang == lang;
        let told = !needs_text || v.transcript.as_deref().is_some_and(|t| !t.trim().is_empty());
        (!same_lang, !told, if v.card.favorite { 0 } else if v.card.source == "pack" { 1 } else { 2 })
    };
    voices.iter().filter(own).min_by_key(rank).map(|v| v.name.clone())
}

/// Файлы голоса и их суффиксы после имени (`.wav`, `.words.json`, `.MP3.txt` …), в папке и в `.originals`.
fn sidecars(dir: &Path, name: &str) -> Result<Vec<(PathBuf, String)>, String> {
    let suffixes: Vec<String> = AUDIO_EXTS.iter().chain(PHOTO_EXTS.iter()).chain(["json", "words.json"].iter()).map(|e| format!(".{e}")).collect();
    let mut all = Vec::new();
    for folder in [dir.to_path_buf(), dir.join(ORIGINALS)] {
        for suffix in &suffixes {
            let p = folder.join(format!("{name}{suffix}"));
            if p.is_file() {
                all.push((p, suffix.clone()));
            }
        }
        for path in transcript_files(&folder, name)? {
            let suffix = path.file_name().and_then(|s| s.to_str()).and_then(|s| s.strip_prefix(name))
                .ok_or_else(|| format!("{}: unexpected transcript name", path.display()))?.to_owned();
            all.push((path, suffix));
        }
    }
    Ok(all)
}

pub fn rename(dir: &Path, from: &str, to: &str) -> Result<(), String> {
    if to.is_empty() {
        return Err("the new name is empty".into());
    }
    if from == to {
        published(dir, from)?;
        return Ok(());
    }
    change_names(dir, [from].into_iter().collect(), Some(to))
}

/// A variant points at a voice of its own that exists, and a voice with variants is not one itself.
pub fn check_variant(dir: &Path, name: &str, card: &VoiceCard) -> Result<(), String> {
    if card.variant_of.is_empty() {
        return Ok(());
    }
    if card.variant_of == name {
        return Err("a voice cannot be a variant of itself".into());
    }
    let _visible = published(dir, &card.variant_of)?;
    namespace::ownership(dir, &card.variant_of)?;
    audio_path(dir, &card.variant_of).ok_or_else(|| format!("no voice named {}", card.variant_of))?;
    if !read_card(dir, &card.variant_of)?.variant_of.is_empty() {
        return Err(format!("{} is itself a variant: name the voice it belongs to", card.variant_of));
    }
    let (voices, _) = list(dir);
    if voices.iter().any(|v| v.card.variant_of == name) {
        return Err(format!("{name} has variants of its own, so it cannot be one"));
    }
    if card.variant.is_empty() {
        return Err("a variant needs a name, such as angry or whisper".into());
    }
    Ok(())
}

pub fn delete(dir: &Path, name: &str) -> Result<(), String> {
    delete_many(dir, [name])
}

pub(super) fn delete_many<'a>(dir: &Path, names: impl IntoIterator<Item = &'a str>) -> Result<(), String> {
    change_names(dir, names.into_iter().collect(), None)
}

fn change_names(dir: &Path, names: std::collections::BTreeSet<&str>, rename_to: Option<&str>) -> Result<(), String> {
    let mut targets = names.iter().copied().chain(rename_to).collect::<Vec<_>>();
    targets.sort_unstable();
    let _writers = if rename_to.is_some() {
        namespace::writers(dir, targets.iter().copied())?
    } else {
        namespace::direct(dir, targets.iter().copied())?
    };
    let _guards = mutation_guards(dir, &targets)?;
    let _moves = (!_guards.is_empty()).then(|| lock(dir, BUNDLE_MOVES)).transpose()?;
    if let Some(to) = rename_to {
        check_pending(dir, to)?;
        if audio_path(dir, to).is_some() {
            return Err(format!("a voice named {to} already exists"));
        }
        namespace::vacant(dir, to)?;
    }
    let mut files = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for &name in &names {
        let _visible = published(dir, name)?;
        namespace::ownership(dir, name)?;
        audio_path(dir, name).ok_or_else(|| format!("no voice named {name}"))?;
        // Preserve sidecars' audio-first order: an open WAV may deny deletion.
        files.extend(sidecars(dir, name)?.into_iter().filter(|(path, _)| seen.insert(path.clone())));
    }
    // A later sharing violation must also restore earlier members of the batch.
    let stage = tempfile::tempdir_in(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let root = stage.path().to_owned();
    let mut moves = Vec::new();
    for (index, (path, suffix)) in files.into_iter().enumerate() {
        let target = if let Some(to) = rename_to {
            let target = path.with_file_name(format!("{to}{suffix}"));
            if regular(&target)? {
                return Err(format!("{} already exists", target.display()));
            }
            target
        } else {
            root.join(index.to_string())
        };
        moves.push((path, target));
    }
    let mut dependent_guards = Vec::new();
    let mut dependent_writers = Vec::new();
    let (_, survivors) = occupied_names(dir)?;
    for name in survivors.iter().filter(|n| !names.contains(n.as_str())) {
        let live = dir.join(format!("{name}.json"));
        let mut card = {
            let _reader = (!_guards.is_empty()).then(|| read_lock(dir, name)).transpose()?;
            if !regular(&live)? {
                continue;
            }
            read_card(dir, name)?
        };
        if !names.contains(card.variant_of.as_str()) {
            continue;
        }
        dependent_writers.extend(namespace::direct(dir, [name.as_str()])?);
        dependent_guards.extend(mutation_guards(dir, &[name])?);
        check_pending(dir, name)?;
        namespace::ownership(dir, name)?;
        if !regular(&live)? || seen.contains(&live) || read_card(dir, name)? != card {
            return Err(CHANGED.into());
        }
        if let Some(to) = rename_to {
            card.variant_of = to.into();
        } else {
            card.variant_of.clear();
            card.variant.clear();
        }
        let index = moves.len();
        let prepared = root.join(format!("card-{index}"));
        let bytes = serde_json::to_vec_pretty(&card).map_err(|e| e.to_string())?;
        std::fs::write(&prepared, bytes).map_err(|e| format!("{}: {e}", prepared.display()))?;
        moves.push((live.clone(), root.join(format!("previous-{index}"))));
        moves.push((prepared, live));
    }
    transaction::publish(stage, moves, |src, dst| std::fs::rename(src, dst), || Ok(()))
}

pub fn set_photo(dir: &Path, name: &str, bytes: &[u8], ext: &str) -> Result<(), String> {
    let _writers = namespace::writers(dir, [name])?;
    namespace::ownership(dir, name)?;
    let _moves = read_lock(dir, BUNDLE_MOVES)?;
    let _visible = published(dir, name)?;
    let ext = ext.to_ascii_lowercase();
    let ext = if ext == "jpeg" { "jpg".to_string() } else { ext };
    if !PHOTO_EXTS.contains(&ext.as_str()) {
        return Err("the photo must be JPG, PNG or WebP".into());
    }
    audio_path(dir, name).ok_or_else(|| format!("no voice named {name}"))?;
    for e in PHOTO_EXTS {
        let p = dir.join(format!("{name}.{e}"));
        if p.is_file() {
            std::fs::remove_file(&p).map_err(|er| format!("{}: {er}", p.display()))?;
        }
    }
    write_atomic(&dir.join(format!("{name}.{ext}")), bytes)
}

/// Имя, свободное в папке: `base`, затем `base 2`, `base 3`…
pub fn free_name(dir: &Path, base: &str) -> String {
    match occupied_names(dir).and_then(|(names, _)| namespace::allocate(dir, base, &names)) {
        Ok(name) => name,
        Err(error) => {
            eprintln!("voice library: {error}");
            String::new()
        }
    }
}

pub(super) fn available_name(base: &str, occupied: &std::collections::BTreeSet<String>) -> String {
    namespace::candidates(base)
        .find(|n| namespace::keys(n).all(|key| !occupied.contains(&key))).expect("an unused name")
}

fn committed_project_readonly(journal: &Path) -> Result<bool, String> {
    let committed = journal.join("committed");
    if regular(&committed)? {
        return Ok(true);
    }
    let prepared = journal.join("prepared");
    let staged = regular(&prepared)?;
    let path = if staged { prepared } else { journal.join("project") };
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return regular(&committed),
        Err(e) => return Err(e.to_string()),
    };
    let document: PathBuf = serde_json::from_reader(file).map_err(|e| e.to_string())?;
    let saved = if staged { !regular(&document)? } else { regular(&document)? };
    Ok(saved || regular(&committed)?)
}

fn scan_occupied_names(
    dir: &Path, resolve_journal: bool,
) -> Result<(std::collections::BTreeSet<String>, std::collections::BTreeSet<String>), String> {
    let mut names = std::collections::BTreeSet::new();
    let mut audio_stems = std::collections::BTreeSet::new();
    let work = dir.join(WORK);
    for folder in [dir.to_owned(), dir.join(ORIGINALS), work.clone()] {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: {e}", folder.display())),
        };
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let filename = entry.file_name();
            let file = filename.to_string_lossy();
            if file.starts_with('.') {
                continue;
            }
            let Some((name, ext)) = file.rsplit_once('.') else { continue };
            let ext = ext.to_ascii_lowercase();
            if folder == work {
                if ext == "pending" && (entry.metadata().map_err(|e| e.to_string())?.len() != 0
                    || (work.join(JOURNAL).join(&filename).try_exists().map_err(|e| e.to_string())?
                        && !(if resolve_journal {
                            committed_project(&work.join(JOURNAL))?
                        } else {
                            committed_project_readonly(&work.join(JOURNAL))?
                        }))) {
                    names.extend(namespace::keys(name));
                    audio_stems.remove(name);
                }
                continue;
            }
            if folder == dir && AUDIO_EXTS.contains(&ext.as_str()) && filename.to_str().is_some()
                && entry.file_type().map_err(|e| e.to_string())?.is_file() {
                audio_stems.insert(name.to_owned());
            }
            if AUDIO_EXTS.contains(&ext.as_str()) || PHOTO_EXTS.contains(&ext.as_str()) || matches!(ext.as_str(), "txt" | "lab" | "json") {
                names.extend(namespace::keys(name));
            }
        }
    }
    for stem in &audio_stems {
        if namespace::pending(dir, stem)? {
            continue;
        }
        if let Some(parent) = variant_parent(dir, stem)? {
            names.extend(namespace::keys(&parent));
        }
    }
    Ok((names, audio_stems))
}

pub(super) fn occupied_names(dir: &Path) -> Result<(std::collections::BTreeSet<String>, std::collections::BTreeSet<String>), String> {
    scan_occupied_names(dir, true)
}

pub(super) fn occupied_names_readonly(dir: &Path) -> Result<(std::collections::BTreeSet<String>, std::collections::BTreeSet<String>), String> {
    scan_occupied_names(dir, false)
}

pub(super) fn check_reuse(dir: &Path, name: &str, ambiguous: &std::collections::BTreeSet<String>) -> Result<(), String> {
    if super::checked_zip::portable_keys(name).iter().any(|key| ambiguous.contains(key)) {
        return Err(format!("{name}: ambiguous voice sidecar"));
    }
    namespace::check_family_pending(dir, name)?;
    namespace::ownership(dir, name)?;
    transaction::check_slots(dir, name)
}

pub(super) fn matches_reference(dir: &Path, name: &str, audio: &Path, size: u64, text: Option<blake3::Hash>, card: &VoiceCard) -> Result<bool, String> {
    use std::io::Read;
    let Some(path) = audio_path(dir, name) else { return Ok(false) };
    if AUDIO_EXTS.iter().filter(|ext| dir.join(format!("{name}.{ext}")).is_file()).count() != 1 {
        return Err(format!("{name}: multiple audio files"));
    }
    if !regular(&path)? {
        return Ok(false);
    }
    let compare = || -> std::io::Result<bool> {
        let mut local = std::fs::File::open(&path)?;
        let mut incoming = std::fs::File::open(audio)?;
        if local.metadata()?.len() != size {
            return Ok(false);
        }
        let mut left = [0; 16384];
        let mut right = [0; 16384];
        let mut remaining = size;
        while remaining > 0 {
            let count = remaining.min(left.len() as u64) as usize;
            local.read_exact(&mut left[..count])?;
            incoming.read_exact(&mut right[..count])?;
            if left[..count] != right[..count] {
                return Ok(false);
            }
            remaining -= count as u64;
        }
        Ok(local.read(&mut left)? == 0 && incoming.read(&mut right)? == 0)
    };
    if !compare().map_err(|e| format!("{}: {e}", path.display()))? {
        return Ok(false);
    }
    let files = transcript_files(dir, name)?;
    let local = files.first().map(|file| transcript_digest(file)).transpose()?.flatten();
    let existing = read_card(dir, name)?;
    Ok(local == text && existing.kind == card.kind
        && existing.variant_of == card.variant_of && existing.variant == card.variant && existing.rotate == card.rotate)
}

/// Новый голос из звукового файла: WAV с громкостью рефа -20 LUFS (пик -2 dBTP), под свободным именем.
pub fn import_audio(dir: &Path, base: &str, src: &Path, card: VoiceCard) -> Result<String, String> {
    import_reference(dir, base, src, card, "").map(|v| v["name"].as_str().expect("voice name").to_owned())
}

pub(super) fn import_reference(dir: &Path, base: &str, src: &Path, card: VoiceCard, text: &str) -> Result<Value, String> {
    let name = namespace::allocate(dir, base, &occupied_names(dir)?.0)?;
    let tx = Transaction::new(dir, &name, "")?;
    normalize_reference(src, &tx.next.join(format!("{name}.wav")))?;
    write_card(&tx.next, &name, &card)?;
    if !text.trim().is_empty() {
        write_transcript(&tx.next, &name, text)?;
    }
    tx.commit_edit(&name, Change::Import)
}

#[cfg(test)]
pub(super) fn import_files(dir: &Path, name: &str, files: &[(String, Vec<u8>)]) -> Result<(), String> {
    let sources = files.iter().map(|(ext, data)| Ok((ext.as_str(), data.as_slice(), data.len() as u64)));
    commit_imports(dir, vec![prepare_import(dir, name, sources)?], |_| Ok(()))
}

pub(super) struct PreparedImport {
    tx: Transaction,
    name: String,
    files: Vec<(String, InstallFile)>,
}

impl PreparedImport {
    pub(super) fn digests(&self) -> impl Iterator<Item = &str> {
        self.files.iter().map(|(_, file)| file.digest.as_str())
    }
}

pub(super) fn commit_imports<T>(
    dir: &Path, imports: Vec<PreparedImport>,
    finish: impl FnOnce(std::collections::BTreeMap<String, String>) -> Result<T, String>,
) -> Result<T, String> {
    commit_with_markers(dir, imports, finish, |marker, pending| {
        marker.set_len(u64::from(pending))?;
        marker.sync_all()
    })
}

pub(super) fn commit_with_markers<T>(
    dir: &Path, imports: Vec<PreparedImport>,
    finish: impl FnOnce(std::collections::BTreeMap<String, String>) -> Result<T, String>,
    mut mark: impl FnMut(&std::fs::File, bool) -> std::io::Result<()>,
) -> Result<T, String> {
    if imports.is_empty() {
        return finish(std::collections::BTreeMap::new());
    }
    let _writers = namespace::writers(dir, imports.iter().map(|item| item.name.as_str()))?;
    let (occupied, _) = occupied_names(dir)?;
    for item in &imports {
        if namespace::keys(&item.name).any(|key| occupied.contains(&key)) {
            return Err(CHANGED.into());
        }
    }
    publication_file(dir)?;
    let work = dir.join(WORK);
    let journal = work.join(JOURNAL);
    let stage = tempfile::tempdir_in(&work).map_err(|e| e.to_string())?;
    let next = stage.path().join("next");
    std::fs::create_dir(&next).map_err(|e| e.to_string())?;
    let marker_file = |name: &str, installed: bool| -> Result<std::fs::File, String> {
        let path = work.join(format!("{name}.pending"));
        let file = std::fs::File::options().read(true).write(true).create(true).truncate(false)
            .open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if installed {
            // No durable reader can retain a pending bundle. A listing may
            // briefly hold its marker while checking the publication record.
            file.lock().map_err(|e| format!("{}: {e}", path.display()))?;
        } else {
            file.try_lock().map_err(|e| match e {
                std::fs::TryLockError::WouldBlock => CHANGED.to_owned(),
                _ => format!("{}: {e}", path.display()),
            })?;
        }
        Ok(file)
    };
    let mut installed = Vec::new();
    let mut active = false;
    let retired = stage.path().join("retired");
    let result = (|| {
        for PreparedImport { tx, name, files } in imports {
            let marker = marker_file(&name, false)?;
            if marker.metadata().map_err(|e| e.to_string())?.len() != 0 {
                return Err(format!("{name}: unresolved voice import"));
            }
            std::fs::File::create_new(next.join(format!("{name}.pending"))).map_err(|e| e.to_string())?;
            if audio_path(dir, &name).is_some() {
                return Err(CHANGED.into());
            }
            // An unlocked, nonempty marker is a quarantine, not a committed
            // voice. Persist it before the transaction makes any file live.
            if let Err(e) = mark(&marker, true) {
                let mut error = format!("{name}: {e}");
                if let Err(cleanup) = marker.set_len(0) {
                    error.push_str(&format!("; rollback {name}: {cleanup}"));
                }
                return Err(error);
            }
            let voice = tx.commit_checked(Change::Import, |from, to| {
                let key = from.file_name().and_then(|file| file.to_str());
                let (_, owner) = files.iter().find(|(file, _)| Some(file.as_str()) == key)
                    .ok_or_else(|| std::io::Error::other(CHANGED))?;
                owner.verify(from).map_err(std::io::Error::other)?;
                move_install(from, to)
            }, || {
                namespace::check_pending_aliases(dir, &name)?;
                if !namespace::family_files(dir, &name)?.is_empty() {
                    return Err(CHANGED.into());
                }
                Ok(())
            }).map_err(|error| {
                if files.iter().all(|(file, _)| matches!(dir.join(file).try_exists(), Ok(false))) {
                    if let Err(e) = marker.set_len(0) {
                        return format!("{error}; rollback {name}: {e}");
                    }
                }
                error
            })?;
            installed.push((name, files, voice["revision"].as_str().expect("voice revision").to_owned()));
        }
        // Install the complete recovery set before clearing even one marker.
        std::fs::rename(&next, &journal).map_err(|e| e.to_string())?;
        active = true;
        for (name, _, _) in &installed {
            let marker = marker_file(name, true)?;
            mark(&marker, false).map_err(|e| format!("{name}: publication failed: {e}"))?;
        }
        for (name, files, _) in &installed {
            namespace::check_pending_aliases(dir, name)?;
            if namespace::family_files(dir, name)?.len() != files.len() {
                return Err(CHANGED.into());
            }
            for (file, owner) in files {
                owner.verify(&dir.join(file))?;
            }
        }
        let value = finish(installed.iter().map(|(name, _, revision)| (name.clone(), revision.clone())).collect())?;
        // A successful project callback still holds the collection gate.
        // Never roll its published project back on a journal cleanup error.
        let saved = match committed_project(&journal) {
            Ok(saved) => saved,
            Err(e) => {
                tracing::warn!("journal confirmation deferred: {e}");
                true
            }
        };
        if let Err(e) = std::fs::rename(&journal, &retired) {
            if !saved {
                return Err(format!("{}: {e}", journal.display()));
            }
            tracing::warn!("published project; deferred import journal cleanup: {e}");
        }
        Ok(value)
    })();
    result.map_err(|mut error| {
        for (name, files, revision) in installed.into_iter().rev() {
            let marker = match marker_file(&name, true) {
                Ok(file) => file,
                Err(e) => {
                    active = false; // Keep the journal until recovery can rearm this marker.
                    error.push_str(&format!("; rollback {name}: {e}"));
                    continue;
                }
            };
            let quarantine = marker.set_len(1).and_then(|_| marker.sync_all());
            // Another editor may have acquired the voice since its individual commit.
            let undo = || -> Result<(), String> {
                // A temporary reader is not an edit. Wait on the same file as
                // transaction::lock before checking whether this commit still owns the files.
                let _guard = std::fs::File::options().read(true).write(true)
                    .open(dir.join(WORK).join(format!("{name}.lock"))).map_err(|e| e.to_string())?;
                _guard.lock().map_err(|e| e.to_string())?;
                if installed_revision(dir, &name)? != revision {
                    return Err(CHANGED.into());
                }
                let stage = tempfile::tempdir_in(dir.join(WORK)).map_err(|e| e.to_string())?;
                let mut moves = Vec::new();
                for (file, owner) in files {
                    let path = dir.join(&file);
                    owner.verify(&path)?;
                    moves.push((path, stage.path().join(file)));
                }
                publish_install(stage, moves, move_install, |_| Ok(()))?;
                marker.set_len(0).map_err(|e| e.to_string())
            };
            if let Err(cause) = undo() {
                error.push_str(&format!("; rollback {name}: {cause}"));
                if let Err(e) = quarantine {
                    error.push_str(&format!("; quarantine {name}: {e}"));
                    active = false; // The journal remains the durable quarantine.
                }
            }
        }
        if active {
            if let Err(e) = std::fs::rename(&journal, &retired) {
                error.push_str(&format!("; rollback {}: {e}", journal.display()));
            }
        }
        error
    })
}

pub(super) fn transcript_digest(path: &Path) -> Result<Option<blake3::Hash>, String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut buffer = [0; 16384];
    let mut carry = 0;
    let mut hash = blake3::Hasher::new();
    let mut trimmed = None;
    loop {
        let n = file.read(&mut buffer[carry..]).map_err(|e| format!("{}: {e}", path.display()))?;
        let bytes = &buffer[..carry + n];
        let chunk = match std::str::from_utf8(bytes) {
            Ok(text) => text,
            Err(e) if n > 0 && e.error_len().is_none() => std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        if n == 0 {
            return Ok(trimmed);
        }
        // Trailing space stays in the running hash: it may become internal in the next chunk.
        let text = if trimmed.is_none() { chunk.trim_start() } else { chunk };
        let body = text.trim_end();
        if !body.is_empty() {
            trimmed = Some(hash.update(body.as_bytes()).finalize());
        }
        hash.update(&text.as_bytes()[body.len()..]);
        let valid = chunk.len();
        let end = bytes.len();
        buffer.copy_within(valid..end, 0);
        carry = end - valid;
    }
}

pub(super) fn prepare_import<'a, R: std::io::Read>(
    dir: &Path, name: &str, files: impl Iterator<Item = Result<(&'a str, R, u64), String>>,
) -> Result<PreparedImport, String> {
    let tx = Transaction::new(dir, name, "")?;
    let mut installed = Vec::new();
    for file in files {
        let (ext, mut data, size) = file?;
        let file = format!("{name}.{ext}");
        let path = tx.next.join(&file);
        if regular(&path)? {
            return Err(format!("duplicate voice file: {name}.{ext}"));
        }
        {
            let mut out = std::fs::File::create_new(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let copied = std::io::copy(&mut data, &mut out).map_err(|e| format!("{}: {e}", path.display()))?;
            if copied != size {
                return Err(format!("{name}.{ext}: incomplete voice file"));
            }
            super::checked_zip::check_sidecar(&file, copied, false)?;
        }
        if ext == "json" {
            // Validate the exact bytes being installed. Pretty-printing and filling
            // defaults here can turn a transferable card into an oversized one.
            read_card(&tx.next, name)?;
        }
        installed.push((file, InstallFile::open(&path)?));
    }
    transaction::check_slots(dir, name)?;
    transaction::check_slots(&tx.next, name)?;
    let _guard = lock(dir, name)?;
    Ok(PreparedImport { tx, name: name.to_owned(), files: installed })
}

pub(super) fn save_transfer(
    dir: &Path, name: &str, card: &VoiceCard, text: &str, audio: &[u8], normalize: bool,
    source: &super::snapshot::VoiceSnapshot, verify: impl FnOnce() -> Result<(), String>,
    after_install: impl FnOnce() -> Result<(), String>,
) -> Result<Value, String> {
    if sanitize(name) != name || !name.chars().any(char::is_alphanumeric) {
        return Err(t!("voice-transfer-name"));
    }
    let tx = Transaction::new(dir, name, "")?;
    let wav = tx.next.join(format!("{name}.wav"));
    if normalize {
        let raw = tx.next.with_file_name("sample.wav");
        std::fs::write(&raw, audio).map_err(|e| e.to_string())?;
        normalize_reference(&raw, &wav)?;
    } else {
        std::fs::write(&wav, audio).map_err(|e| e.to_string())?;
    }
    write_card(&tx.next, name, card)?;
    write_transcript(&tx.next, name, text)?;
    let staged = voice_revision(&tx.next, name)?;
    let parent = source.parent.as_ref().map(|p| p.name.as_str());
    let _writers = namespace::writers(dir, [name, &source.name].into_iter().chain(parent))?;
    let _moves = edit_access(dir)?;
    tx.commit_verified(Change::Import, move_install, || {
        check_pending(dir, name)?;
        namespace::vacant(dir, name)?;
        check_variant(dir, name, card)?;
        if !super::snapshot::same_snapshot_in(dir, source)?
            || voice_revision(wav.parent().ok_or(CHANGED)?, name)? != staged
        {
            return Err(CHANGED.into());
        }
        verify()
    }, after_install)
}

pub(super) fn normalize_reference(src: &Path, dst: &Path) -> Result<(), String> {
    crate::audio::media::loudnorm(src, dst, -20.0, -2.0, 11.0)
}

/// Заменить звук голоса очищенным, сохранив исходник в `.originals` (только первый: повторная очистка не
/// затирает настоящий исходник уже очищенным звуком).
pub fn replace_with_cleaned(dir: &Path, name: &str, cleaned: &Path) -> Result<(), String> {
    let snapshot = Snapshot::for_edit(dir, name, None)?;
    snapshot.replace_audio(name, cleaned, true, normalize_reference, loudness).map(|_| ())
}

/// A reference quieter than this (LUFS) is offered to be levelled: 6 dB under the −20 a voice added from a file gets.
pub const QUIET_LUFS: f64 = -26.0;

/// The voice's sound brought to the reference loudness (−20 LUFS, as a voice added from a file), its sound before kept in
/// `.originals` as a cleaning keeps it. Answers the loudness it has now. A sound with too little speech to measure is
/// refused untouched: raised to the target, its noise would be.
pub(super) fn save_microphone(
    dir: &Path, name: &str, wav: &[u8],
    write: impl FnOnce(&Path, &str, &VoiceCard) -> Result<(), String>,
) -> Result<String, String> {
    let tx = Transaction::new(dir, name, "")?;
    std::fs::write(tx.next.join(format!("{name}.wav")), wav).map_err(|e| e.to_string())?;
    write(&tx.next, name, &VoiceCard {
        source: "mic".into(),
        consent: "own".into(),
        ..Default::default()
    })?;
    let saved = tx.commit_edit(name, Change::Import)?;
    Ok(saved["revision"].as_str().expect("voice revision").to_owned())
}

pub(crate) fn level_recording(dir: &Path, name: &str) -> Result<f64, String> {
    let _recording = recording_access(dir)?;
    level_voice(dir, name)
}

pub fn level_voice(dir: &Path, name: &str) -> Result<f64, String> {
    let voice = level_expected(dir, name, None)?;
    voice["card"]["lufs"].as_f64().ok_or_else(|| t!("media-loudnorm-silent"))
}

pub(super) fn level_expected(dir: &Path, name: &str, expected: Option<&str>) -> Result<Value, String> {
    let snapshot = Snapshot::for_edit(dir, name, expected)?;
    snapshot.process(|source| loudness(&source.audio))?;
    let source = snapshot.audio.clone();
    snapshot.replace_audio(name, &source, false, normalize_reference, loudness)
}

/// The voice's loudness (LUFS of its reference), measured and kept on its card.
pub fn measure_level(dir: &Path, name: &str) -> Result<f64, String> {
    let mut snapshot = Snapshot::for_edit(dir, name, None)?;
    let lufs = snapshot.process(|source| loudness(&source.audio))?;
    snapshot.card.lufs = Some(lufs);
    write_card(&snapshot.tx.next, name, &snapshot.card)?;
    snapshot.tx.commit_edit(name, Change::Card)?;
    Ok(lufs)
}

pub(super) fn loudness(audio: &Path) -> Result<f64, String> {
    let work = tempfile::Builder::new().prefix("lufs-").tempdir().map_err(|e| e.to_string())?;
    let wav = work.path().join("ref.wav");
    crate::audio::media::extract_audio(audio, &wav, 24_000, 1)?;
    let (x, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
    let lufs = crate::audio::loudness::integrated_lufs(&x, sr).ok_or_else(|| t!("media-loudnorm-silent"))?;
    Ok((lufs * 10.0).round() / 10.0)
}

impl Snapshot {
    pub(super) fn replace_audio(
        mut self, name: &str, src: &Path, cleaned: bool,
        normalize: impl FnOnce(&Path, &Path) -> Result<(), String>,
        measure: impl FnOnce(&Path) -> Result<f64, String>,
    ) -> Result<Value, String> {
        let target = self.tx.next.join(format!("{name}.wav"));
        self.process(|_| normalize(src, &target))?;
        self.card.cleaned |= cleaned;
        self.card.lufs = if cleaned { None } else { Some(measure(&target)?) };
        write_card(&self.tx.next, name, &self.card)?;
        self.tx.commit_edit(name, Change::Audio)
    }
}

pub fn read_words(dir: &Path, name: &str) -> Option<Vec<crate::voices::ref_pick::Word>> {
    super::snapshot::words(dir, name).unwrap_or_else(|error| {
        tracing::warn!("voice word lookup failed: {error}");
        None
    })
}

pub fn write_words(dir: &Path, name: &str, words: &[crate::voices::ref_pick::Word]) -> Result<(), String> {
    let _writers = namespace::direct(dir, [name])?;
    namespace::ownership(dir, name)?;
    let _namespace = mutation_guards(dir, &[])?;
    let _visible = check_pending(dir, name)?;
    let text = serde_json::to_string(words).map_err(|e| e.to_string())?;
    write_atomic(&dir.join(format!("{name}.words.json")), text.as_bytes())
}

pub(super) struct Reference {
    tx: Transaction,
    current: String,
    original: Option<String>,
    card: VoiceCard,
    pub(super) audio: PathBuf,
    pub(super) revision: String,
    pub(super) words: Vec<Word>,
}

// Restore the recording's processing state, not a historical parent or attribution.
pub(super) fn original_card(original: VoiceCard, current: VoiceCard) -> VoiceCard {
    VoiceCard { cleaned: original.cleaned, ..current }
}

impl Reference {
    pub(super) fn capture(dir: &Path, name: &str, original: bool, expected: Option<&str>) -> Result<Option<Self>, String> {
        let _guard = lock(dir, name)?;
        let current = voice_revision(dir, name)?;
        let originals = dir.join(ORIGINALS);
        let source = if original { originals.as_path() } else { dir };
        if original && expected.is_none() && audio_path(source, name).is_none() {
            return Ok(None);
        }
        let original = original.then(|| voice_revision(source, name)).transpose()?;
        let mut hash = blake3::Hasher::new();
        hash.update(b"voice-reference\0");
        hash.update(name.as_bytes());
        hash.update(if original.is_some() { b"\0original" } else { b"\0current" });
        hash.update(current.as_bytes());
        if let Some(rev) = &original {
            hash.update(rev.as_bytes());
        }
        let revision = hash.finalize().to_hex().to_string();
        if expected.is_some_and(|value| value != revision) {
            return Err(CHANGED.into());
        }
        if !read_words(source, name).is_some_and(|words| !words.is_empty()) {
            return Ok(None);
        }
        let tx = Transaction::new(dir, name, &current)?;
        let frozen = tx.source();
        tx.copy_bundle(source, &frozen, original.as_ref().unwrap_or(&current))?;
        let audio = audio_path(&frozen, name).ok_or(CHANGED)?;
        let words = read_words(&frozen, name).ok_or(CHANGED)?;
        let mut card = read_card(&frozen, name)?;
        if original.is_some() {
            card = original_card(card, read_card(dir, name)?);
        }
        Ok(Some(Self { tx, current, original, card, audio, revision, words }))
    }

    pub(super) fn verify(&self, dir: &Path, name: &str) -> Result<(), String> {
        if voice_revision(dir, name)? != self.current {
            return Err(CHANGED.into());
        }
        if let Some(original) = &self.original {
            if voice_revision(&dir.join(ORIGINALS), name)? != *original {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }

    pub(super) fn save(
        self, dir: &Path, name: &str, keep_as: Option<&str>,
        render: impl FnOnce(&Path, &Path, &[Word]) -> Result<(Vec<Word>, f64), String>,
    ) -> Result<Value, String> {
        let target = keep_as.unwrap_or(name);
        let mut card = self.card.clone();
        let variant = if keep_as.is_some() {
            if name.to_lowercase() == target.to_lowercase() || !card.variant_of.is_empty() || audio_path(dir, target).is_some() {
                return Err(t!("voice-ref-invalid"));
            }
            card.variant_of = name.to_owned();
            card.variant = target.chars().take(32).collect();
            card.source = "file".into();
            card.source_revision = None;
            Some(Transaction::new(dir, target, "")?)
        } else {
            None
        };
        let next = &variant.as_ref().unwrap_or(&self.tx).next;
        let (words, duration) = render(&self.audio, &next.join(format!("{target}.wav")), &self.words)?;
        let text = super::ref_pick::join_reference_words(words.iter().map(|w| w.word.as_str()));
        card.duration_s = Some(duration);
        card.lufs = None;
        card.transcript_auto = true;
        write_card(next, target, &card)?;
        write_transcript(next, target, &text)?;
        write_words(next, target, &words)?;
        let _writers = namespace::writers(dir, [name, target])?;
        let _namespace = variant.is_some().then(|| namespace_access(dir)).transpose()?;
        let _moves = edit_access(dir)?;
        if let Some(tx) = variant {
            let _source = lock(dir, name)?;
            tx.commit_checked(Change::Import, move_install, || {
                check_pending(dir, target)?;
                namespace::vacant(dir, target)?;
                namespace::ownership(dir, name)?;
                self.verify(dir, name)?;
                check_variant(dir, target, &card).map_err(|_| t!("voice-ref-invalid"))
            })
        } else {
            self.tx.commit_checked(Change::Trim, move_install, || {
                check_pending(dir, name)?;
                namespace::ownership(dir, name)?;
                if let Some(original) = &self.original {
                    if voice_revision(&dir.join(ORIGINALS), name)? != *original {
                        return Err(CHANGED.into());
                    }
                }
                Ok(())
            })
        }
    }
}

/// Оставить от рефа кусок `start..end`: звук обрезается, текст и тайминги — по словам куска; исходник со всем
/// его текстом остаётся в `.originals`.
pub fn apply_ref(dir: &Path, name: &str, start: f64, end: f64) -> Result<(), String> {
    trim(dir, name, start, end, crate::audio::media::trim_ref).map(|_| ())
}

pub(super) fn trim(
    dir: &Path, name: &str, start: f64, end: f64,
    cut: impl FnOnce(&Path, &Path, f64, f64) -> Result<(), String>,
) -> Result<Value, String> {
    trim_expected(dir, name, start, end, None, cut)
}

pub(super) fn trim_expected(
    dir: &Path, name: &str, start: f64, end: f64, expected: Option<&str>,
    cut: impl FnOnce(&Path, &Path, f64, f64) -> Result<(), String>,
) -> Result<Value, String> {
    if !(end.is_finite() && end > start && start >= 0.0) {
        return Err(format!("bad window {start}..{end}"));
    }
    let snapshot = Snapshot::for_edit(dir, name, expected)?;
    let words = super::snapshot::words(&snapshot.tx.source(), name)?
        .ok_or_else(|| format!("{name} has no word timings: recognise its text first"))?;
    let inside = crate::voices::ref_pick::words_within(&words, start, end);
    let text = inside.iter().map(|w| w.word.trim()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    snapshot.process(|source| cut(&source.audio, &source.tx.next.join(format!("{name}.wav")), start, end))?;
    let Snapshot { tx, mut card, .. } = snapshot;
    if !text.is_empty() {
        write_words(&tx.next, name, &inside)?;
        write_transcript(&tx.next, name, &text)?;
    }
    card.transcript_auto = !text.is_empty();
    card.lufs = None;
    card.duration_s = Some(end - start);
    write_card(&tx.next, name, &card)?;
    tx.commit_edit(name, Change::Trim)
}

/// Вернуть исходник вместо очищенного звука.
pub fn restore_original(dir: &Path, name: &str) -> Result<(), String> {
    restore(dir, name).map(|_| ())
}

pub(super) fn restore(dir: &Path, name: &str) -> Result<Value, String> {
    let read = read_lock(dir, name)?;
    let tx = Transaction::new(dir, name, &voice_revision(dir, name)?)?;
    let originals = dir.join(ORIGINALS);
    original_path(dir, name).ok_or_else(|| format!("{name} has no original kept"))?;
    let original = voice_revision(&originals, name)?;
    tx.copy_bundle(&originals, &tx.next, &original)?;
    let old = read_card(&tx.next, name)?;
    let mut card = read_card(dir, name)?;
    drop(read);
    card.cleaned = old.cleaned;
    card.lufs = None;
    card.transcript_auto = old.transcript_auto && super::snapshot::transcript(&tx.next, name)?.is_some();
    card.duration_s = old.duration_s;
    write_card(&tx.next, name, &card)?;
    tx.commit_edit(name, Change::Restore(original))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn failed_microphone_card_discards_only_its_private_transaction() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let wav = crate::audio::wavio::encode_wav(&[0.5; 80], 16000, 1);
        let result = save_microphone(dir, "Anna", &wav, |stage, name, card| {
            assert_eq!(std::fs::read(stage.join("Anna.wav")).unwrap(), wav);
            assert!(!dir.join("Anna.wav").exists());
            std::fs::create_dir(stage.join("Anna.json")).unwrap();
            write_card(stage, name, card)
        });
        assert!(result.is_err());
        assert!(!dir.join("Anna.wav").exists());
        assert!(!dir.join("Anna.json").exists());
        assert!(save_microphone(dir, "Anna", &wav, write_card).is_ok());
    }

    #[test]
    fn pack_rechecks_the_complete_manifest_even_when_nothing_is_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let stage = tempfile::tempdir_in(dir).unwrap();
        std::fs::write(dir.join("A.wav"), b"audio").unwrap();
        std::fs::write(stage.path().join("A.lab"), b"text").unwrap();
        let hash = |file: PathBuf| crate::setup::sha256_file(&file, &|| false).unwrap().unwrap();
        let audio = hash(dir.join("A.wav"));
        let text = hash(stage.path().join("A.lab"));
        let manifest = [("A.wav", 5, audio.as_str()), ("A.lab", 4, text.as_str())];
        let mut reused = std::collections::BTreeMap::from([("A.wav", InstallFile::open(&dir.join("A.wav")).unwrap())]);
        publish_pack(dir, stage, &manifest, &reused).unwrap();
        reused.insert("A.lab", InstallFile::open(&dir.join("A.lab")).unwrap());
        let repeat = || publish_pack(dir, tempfile::tempdir_in(dir).unwrap(), &manifest, &reused);
        repeat().unwrap();
        std::fs::rename(dir.join("A.wav"), dir.join("saved")).unwrap();
        std::fs::write(dir.join("A.wav"), b"audio").unwrap();
        assert!(repeat().is_err());
        assert_eq!(std::fs::read(dir.join("A.wav")).unwrap(), b"audio");
        std::fs::remove_file(dir.join("A.wav")).unwrap();
        std::fs::rename(dir.join("saved"), dir.join("A.wav")).unwrap();
        for file in ["A.flac", "A.wav.txt", ".work/A.words.pending", ".work/A.wav.snapshot", "A.json"] {
            std::fs::write(dir.join(file), b"mine").unwrap();
            assert!(repeat().is_err(), "{file}");
            assert_eq!(std::fs::read(dir.join(file)).unwrap(), b"mine");
            std::fs::remove_file(dir.join(file)).unwrap();
        }
        std::fs::write(dir.join("A.lab"), b"mine").unwrap();
        assert!(repeat().is_err());
        assert_eq!(std::fs::read(dir.join("A.lab")).unwrap(), b"mine");
        std::fs::write(dir.join("A.lab"), b"text").unwrap();
        repeat().unwrap();
    }

    #[test]
    fn replaced_download_sidecar_survives_undo_and_the_old_copy_is_recoverable() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let files = ["A.txt".to_owned(), "A.json".to_owned(), "A.wav".to_owned()];
        let prepare = |revision: &str| {
            let stage = tempfile::tempdir_in(dir).unwrap();
            std::fs::write(stage.path().join("A.wav"), revision).unwrap();
            std::fs::write(stage.path().join("A.txt"), revision).unwrap();
            write_card(stage.path(), "A", &VoiceCard {
                source_revision: Some(revision.repeat(40)), ..Default::default()
            }).unwrap();
            stage
        };
        publish_download(dir, "A", prepare("a"), &files, move_install).unwrap();
        let stage = prepare("b");
        let recovery = stage.path().to_owned();
        let text = dir.join("A.txt");
        let error = publish_download(dir, "A", stage, &files, |from, to| {
            if to == dir.join("A.wav") && from == recovery.join("A.wav") {
                std::fs::rename(&text, dir.join("displaced"))?;
                std::fs::write(&text, b"b")?;
                return Err(std::io::Error::other("interrupted"));
            }
            move_install(from, to)
        }).unwrap_err();
        assert!(error.contains("interrupted") && error.contains("rollback"), "{error}");
        assert!(error.contains(&recovery.display().to_string()), "{error}");
        assert_eq!(std::fs::read(&text).unwrap(), b"b");
        assert_eq!(std::fs::read(recovery.join("previous/A.txt")).unwrap(), b"a");
        assert!(!install_error(dir, error).contains(&dir.display().to_string()));
    }

    #[test]
    fn download_cannot_claim_an_alias_between_selection_and_publication() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        assert_eq!(free_name(dir, "Anna"), "Anna");
        let download = || {
            let stage = tempfile::tempdir_in(dir).unwrap();
            std::fs::write(stage.path().join("Anna.wav"), b"audio").unwrap();
            let _bundle = lock(dir, "Anna")?;
            publish_download(dir, "Anna", stage, &["Anna.wav".into()], |a, b| std::fs::rename(a, b))
        };
        std::fs::write(dir.join("ANNA.lab"), b"mine").unwrap();
        assert!(download().is_err());
        assert_eq!(std::fs::read(dir.join("ANNA.lab")).unwrap(), b"mine");
        assert!(!dir.join("Anna.wav").exists());
        std::fs::remove_file(dir.join("ANNA.lab")).unwrap();
        let moving = namespace::writers(dir, ["Anna", "Other"]).unwrap();
        assert_eq!(download().unwrap_err(), CHANGED);
        drop(moving);
        download().unwrap();
        assert_eq!(std::fs::read(dir.join("Anna.wav")).unwrap(), b"audio");
    }

    fn voice(dir: &Path, name: &str, ext: &str) {
        std::fs::write(dir.join(format!("{name}.{ext}")), b"RIFF").unwrap();
    }

    fn wav(dir: &Path, name: &str, value: f32) {
        crate::audio::wavio::write_mono_f32(&dir.join(format!("{name}.wav")), &[value; 8000], 8000).unwrap();
    }

    fn timed_voice(dir: &Path) {
        wav(dir, "A", 0.25);
        std::fs::write(dir.join("A.MP3.txt"), "first last").unwrap();
        std::fs::write(dir.join("A.lab"), "backup").unwrap();
        write_words(dir, "A", &[
            Word { word: "first".into(), start: 0.0, end: 0.3 },
            Word { word: "last".into(), start: 0.6, end: 0.9 },
        ]).unwrap();
        write_card(dir, "A", &VoiceCard {
            source_revision: Some("a".repeat(40)), duration_s: Some(1.0), consent: "own".into(), ..Default::default()
        }).unwrap();
    }

    #[test]
    fn two_successful_lookups_can_refer_to_one_or_two_directory_entries() {
        let lower = PathBuf::from("A.mp3.txt");
        let upper = PathBuf::from("A.MP3.txt");
        let both = [lower.clone(), upper.clone()];
        for actual in [&lower, &upper] {
            let entries = [actual.clone(), PathBuf::from("A.extra.mp3.txt")];
            assert_eq!(resolve_transcript_entries(&both, &entries).unwrap(), [actual.clone()]);
        }
        let distinct = [upper.clone(), lower.clone(), PathBuf::from("a.mp3.txt")];
        assert_eq!(resolve_transcript_entries(&both, &distinct).unwrap(), both);
        assert!(resolve_transcript_entries(&both, &[]).is_err());
    }

    #[test]
    fn repeated_trim_restore_and_rename_preserve_actual_pack_entries() {
        for add_lowercase in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            timed_voice(dir);
            let mut expected = vec![(".MP3.txt".to_string(), b"first last".to_vec())];
            if add_lowercase {
                use std::io::Write;
                match std::fs::File::create_new(dir.join("A.mp3.txt")) {
                    Ok(mut file) => {
                        file.write_all(b"second spelling").unwrap();
                        expected.push((".mp3.txt".to_string(), b"second spelling".to_vec()));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => panic!("{e}"),
                }
            }
            let entries = |folder: &Path, name: &str| {
                let mut files = Vec::new();
                for entry in std::fs::read_dir(folder).unwrap() {
                    let entry = entry.unwrap();
                    let actual = entry.file_name().into_string().unwrap();
                    if let Some(suffix) = actual.strip_prefix(name) {
                        if suffix.eq_ignore_ascii_case(".mp3.txt") {
                            files.push((suffix.to_string(), std::fs::read(entry.path()).unwrap()));
                        }
                    }
                }
                files.sort();
                files
            };
            let before = voice_revision(dir, "A").unwrap();
            for _ in 0..2 {
                trim(dir, "A", 0.5, 1.0, |_, dst, _, _| {
                    crate::audio::wavio::write_mono_f32(dst, &[0.25; 4000], 8000)
                }).unwrap();
                assert!(entries(dir, "A").is_empty());
                assert_eq!(entries(&dir.join(ORIGINALS), "A"), expected);
                restore_original(dir, "A").unwrap();
                assert_eq!(entries(dir, "A"), expected);
                assert_eq!(voice_revision(dir, "A").unwrap(), before);
            }
            rename(dir, "A", "B").unwrap();
            assert_eq!(entries(dir, "B"), expected);
            delete(dir, "B").unwrap();
            assert!(entries(dir, "B").is_empty());
        }
    }

    #[test]
    fn trimming_twice_cleaning_and_levelling_keep_one_complete_original() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        timed_voice(dir);
        let original = voice_revision(dir, "A").unwrap();
        let cut = |src: &Path, dst: &Path, start: f64, end: f64| {
            let (samples, sr) = crate::audio::wavio::read_mono_f32(src)?;
            crate::audio::wavio::write_mono_f32(dst, &samples[(start * sr as f64) as usize..(end * sr as f64) as usize], sr)
        };
        for (start, end, offset) in [(0.5, 1.0, 0.1), (0.05, 0.45, 0.05)] {
            trim(dir, "A", start, end, cut).unwrap();
            assert_eq!(read_transcript(dir, "A").as_deref(), Some("last"));
            let words = read_words(dir, "A").unwrap();
            assert_eq!(words.len(), 1);
            assert!((words[0].start - offset).abs() < 1e-6);
            assert!(!dir.join("A.MP3.txt").exists() && !dir.join("A.lab").exists());
            assert_eq!(voice_revision(&dir.join(ORIGINALS), "A").unwrap(), original);
        }
        for clean in [true, false] {
            let source = Snapshot::capture(dir, "A", None).unwrap();
            let input = source.audio.clone();
            source.replace_audio("A", &input, clean, |src, dst| {
                let (mut samples, sr) = crate::audio::wavio::read_mono_f32(src)?;
                samples[0] += 0.1;
                crate::audio::wavio::write_mono_f32(dst, &samples, sr)
            }, |_| Ok(-20.0)).unwrap();
            let card = read_card(dir, "A").unwrap();
            assert!(card.cleaned && card.transcript_auto);
            assert_eq!(card.lufs, (!clean).then_some(-20.0));
            assert_eq!(voice_revision(&dir.join(ORIGINALS), "A").unwrap(), original);
            assert!((read_words(dir, "A").unwrap()[0].start - 0.05).abs() < 1e-6);
        }
        patch_card(dir, "A", &voice_revision(dir, "A").unwrap(), &json!({"favorite": true})).unwrap();
        restore_original(dir, "A").unwrap();
        let card = read_card(dir, "A").unwrap();
        assert!(card.favorite && !card.cleaned && !card.transcript_auto);
        assert_eq!(card.duration_s, Some(1.0));
        assert_eq!(card.consent, "own");
        assert_eq!(card.source_revision, Some("a".repeat(40)));
        assert_eq!(read_transcript(dir, "A").as_deref(), Some("first last"));
        assert_eq!(read_words(dir, "A").unwrap().len(), 2);
        assert_eq!(std::fs::read(dir.join("A.lab")).unwrap(), b"backup");
        assert_eq!(crate::audio::wavio::read_mono_f32(&dir.join("A.wav")).unwrap().0.len(), 8000);
        assert!(original_path(dir, "A").is_none());
        let restored = voice_revision(dir, "A").unwrap();
        trim(dir, "A", 0.0, 0.4, cut).unwrap();
        restore_original(dir, "A").unwrap();
        assert_eq!(voice_revision(dir, "A").unwrap(), restored);
    }

    #[test]
    fn restoring_a_bare_recording_drops_later_transcript_and_timings() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        wav(dir, "A", 0.1);
        let snapshot = Snapshot::capture(dir, "A", None).unwrap();
        let input = snapshot.audio.clone();
        snapshot.replace_audio("A", &input, true, |src, dst| {
            std::fs::copy(src, dst).map(|_| ()).map_err(|e| e.to_string())
        }, |_| unreachable!()).unwrap();
        let words = [Word { word: "new".into(), start: 0.0, end: 0.4 }];
        commit_transcript(dir, "A", &voice_revision(dir, "A").unwrap(), "new", Some(&words), true).unwrap();
        restore_original(dir, "A").unwrap();
        assert!(read_words(dir, "A").is_none() && read_transcript(dir, "A").is_none());
        assert!(!read_card(dir, "A").unwrap().transcript_auto);
    }

    #[test]
    fn a_failed_variant_install_reverses_every_move_with_both_voices_locked() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        timed_voice(dir);
        let before = voice_revision(dir, "A").unwrap();
        let source = Reference::capture(dir, "A", false, None).unwrap().unwrap();
        let tx = Transaction::new(dir, "B", "").unwrap();
        wav(&tx.next, "B", 0.5);
        write_words(&tx.next, "B", &source.words).unwrap();
        write_transcript(&tx.next, "B", "first last").unwrap();
        let card = VoiceCard { variant_of: "A".into(), variant: "B".into(), ..Default::default() };
        write_card(&tx.next, "B", &card).unwrap();
        let _guard = lock(dir, "A").unwrap();
        let mut moves = 0;
        let error = tx.commit_checked(Change::Import, |from, to| {
            assert_eq!(lock(dir, "A").unwrap_err(), CHANGED);
            assert_eq!(lock(dir, "B").unwrap_err(), CHANGED);
            moves += 1;
            if to == dir.join("B.wav") {
                return Err(std::io::Error::other("install failed"));
            }
            std::fs::rename(from, to)
        }, || {
            source.verify(dir, "A")?;
            check_variant(dir, "B", &card)
        }).unwrap_err();
        assert!(error.contains("install failed"));
        assert_eq!(moves, 7);
        assert_eq!(voice_revision(dir, "A").unwrap(), before);
        assert!(sidecars(dir, "B").unwrap().is_empty());
    }

    #[test]
    fn every_bundle_move_rolls_back_or_identifies_recoverable_files() {
        let old = ["A.wav", "A.MP3.txt", "A.lab", "A.words.json", "A.json"];
        let moves = old.len() * 2 + 4;
        for (fail, rollback) in (0..moves).map(|i| (i, None))
            .chain((moves..2 * moves - 1).map(|i| (moves - 1, Some(i))))
        {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            timed_voice(dir);
            let before = old.map(|file| std::fs::read(dir.join(file)).unwrap());
            let snapshot = Snapshot::capture(dir, "A", None).unwrap();
            let staged = &snapshot.tx.next;
            let recovery = staged.parent().unwrap().to_path_buf();
            wav(staged, "A", 0.5);
            write_words(staged, "A", &[]).unwrap();
            write_transcript(staged, "A", "new").unwrap();
            write_card(staged, "A", &VoiceCard::default()).unwrap();
            let mut index = 0;
            let error = snapshot.tx.commit_with(Change::Trim, |from, to| {
                let i = index;
                index += 1;
                if i == fail || Some(i) == rollback {
                    return Err(std::io::Error::other(format!("move {i}")));
                }
                std::fs::rename(from, to)
            }).unwrap_err();
            assert!(error.contains(&format!("move {fail}")), "{error}");
            assert_eq!(index, fail * 2 + 1);
            if let Some(i) = rollback {
                assert!(error.contains("rollback") && error.contains(&format!("move {i}")), "{error}");
                assert!(error.contains(&recovery.display().to_string()) && recovery.is_dir());
            } else {
                assert!(!recovery.exists() && original_path(dir, "A").is_none());
                assert!(!dir.join("A.txt").exists());
            }
            for (file, bytes) in old.into_iter().zip(before) {
                let backup = recovery.join("previous").join(file);
                let path = if backup.is_file() { backup } else { dir.join(file) };
                assert_eq!(std::fs::read(path).unwrap(), bytes, "{error}");
            }
        }
    }

    #[test]
    fn rollback_never_moves_a_replacement_sidecar_back_to_staging() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        timed_voice(dir);
        write_transcript(dir, "A", "mine").unwrap();
        let before = voice_revision(dir, "A").unwrap();
        let tx = Transaction::new(dir, "A", &before).unwrap();
        let recovery = tx.next.parent().unwrap().to_owned();
        write_card(&tx.next, "A", &read_card(dir, "A").unwrap()).unwrap();
        write_transcript(&tx.next, "A", "next").unwrap();
        let text = dir.join("A.txt");
        let error = tx.commit_with(Change::Transcript, |from, to| {
            move_install(from, to)?;
            if to == text {
                std::fs::rename(&text, dir.join("displaced"))?;
                std::fs::write(&text, b"next")?;
            }
            Ok(())
        }).unwrap_err();
        assert!(error.contains("rollback") && error.contains(&recovery.display().to_string()), "{error}");
        assert_eq!(std::fs::read(&text).unwrap(), b"next");
        assert_eq!(std::fs::read(recovery.join("previous/A.txt")).unwrap(), b"mine");
        assert_eq!(read_words(dir, "A").unwrap().len(), 2);
        assert_eq!(std::fs::read(dir.join("A.lab")).unwrap(), b"backup");
    }

    #[test]
    fn trim_cannot_archive_a_different_transcript_with_the_original_audio() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        timed_voice(dir);
        let before = voice_revision(dir, "A").unwrap();
        let error = trim(dir, "A", 0.5, 1.0, |src, dst, _, _| {
            std::fs::write(src.with_extension("lab"), "edited").unwrap();
            crate::audio::wavio::write_mono_f32(dst, &[0.25; 4000], 8000)
        }).unwrap_err();
        assert_eq!(error, CHANGED);
        assert_eq!(voice_revision(dir, "A").unwrap(), before);
        assert!(!dir.join(ORIGINALS).exists());
    }

    #[test]
    fn restore_keeps_the_recordings_own_processing_state_and_the_latest_attribution() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        timed_voice(dir);
        let mut original = read_card(dir, "A").unwrap();
        original.cleaned = true;
        original.lufs = Some(-21.0);
        original.transcript_auto = true;
        write_card(dir, "A", &original).unwrap();
        let cut = trim(dir, "A", 0.5, 1.0, |_, path, _, _| {
            crate::audio::wavio::write_mono_f32(path, &[0.25; 4000], 8000)
        }).unwrap();
        patch_card(dir, "A", cut["revision"].as_str().unwrap(), &json!({"favorite":true,"consent":"permitted"})).unwrap();
        let saved = restore(dir, "A").unwrap();
        assert_eq!(saved, listed_version(dir, "A").unwrap());
        assert_eq!(saved["original"], false);
        assert_eq!(read_card(dir, "A").unwrap(), VoiceCard {
            favorite: true, consent: "permitted".into(), lufs: None, ..original
        });
    }

    #[test]
    fn locks_are_per_voice_and_ambiguous_sidecars_are_never_taken() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        timed_voice(dir);
        wav(dir, "B", 0.1);
        let revision = voice_revision(dir, "A").unwrap();
        let guard = lock(dir, "A").unwrap();
        assert_eq!(commit_transcript(dir, "A", &revision, "", None, false).unwrap_err(), CHANGED);
        std::thread::scope(|scope| {
            scope.spawn(|| commit_transcript(dir, "B", &voice_revision(dir, "B").unwrap(), "mine", None, false)).join().unwrap().unwrap();
        });
        drop(guard);
        assert!(dir.join(WORK).join("A.lock").is_file());
        assert_eq!(read_transcript(dir, "B").as_deref(), Some("mine"));
        for other in ["A.words", "A.MP3"] {
            wav(dir, other, 0.6);
            let other_revision = voice_revision(dir, other).unwrap();
            assert!(commit_transcript(dir, "A", &revision, "", None, false).is_err());
            assert!(commit_transcript(dir, other, &other_revision, "edit", None, false).is_err());
            assert_eq!(voice_revision(dir, "A").unwrap(), revision);
            assert_eq!(voice_revision(dir, other).unwrap(), other_revision);
            std::fs::remove_file(dir.join(format!("{other}.wav"))).unwrap();
        }
        wav(dir, "A.extra", 0.4);
        let extra = voice_revision(dir, "A.extra").unwrap();
        commit_transcript(dir, "A", &revision, "", None, false).unwrap();
        assert_eq!(voice_revision(dir, "A.extra").unwrap(), extra);
        assert!(read_transcript(dir, "A").is_none() && read_words(dir, "A").is_none());
    }

    #[test]
    fn failed_publication_undoes_every_move_and_keeps_unrestored_backups() {
        let incoming = ["A.txt".to_string(), "A.json".to_string(), "A.mp3".to_string()];
        let old = ["A.wav", "A.txt", "A.words.json", "A.json"];
        let moves = old.len() + incoming.len() + 2;
        let failures = (0..moves).map(|i| (i, None))
            .chain((moves..2 * moves - 1).map(|i| (moves - 1, Some(i))));
        for (commit, rollback) in failures {
            let dir = tempfile::tempdir().unwrap();
            let work = dir.path().join(WORK);
            std::fs::create_dir(&work).unwrap();
            let first = tempfile::tempdir_in(&work).unwrap();
            let original_files = ["A.txt".to_string(), "A.json".to_string(), "A.wav".to_string()];
            for file in &old[..2] {
                std::fs::write(first.path().join(file), file.as_bytes()).unwrap();
            }
            write_card(first.path(), "A", &VoiceCard { source_revision: Some("a".repeat(40)), ..Default::default() }).unwrap();
            publish_download(dir.path(), "A", first, &original_files, |from, to| std::fs::rename(from, to)).unwrap();
            let receipt = work.join("A.snapshot");
            let proof = std::fs::read(&receipt).unwrap();
            let stage = tempfile::tempdir_in(dir.path()).unwrap();
            let recovery = stage.path().to_path_buf();
            write_words(dir.path(), "A", &[]).unwrap();
            write_card(stage.path(), "A", &VoiceCard { source_revision: Some("b".repeat(40)), ..Default::default() }).unwrap();
            let before = old.map(|file| std::fs::read(dir.path().join(file)).unwrap());
            std::fs::write(stage.path().join("A.txt"), b"new text").unwrap();
            std::fs::write(stage.path().join("A.mp3"), b"new audio").unwrap();
            let mut index = 0;
            let error = publish_download(dir.path(), "A", stage, &incoming, |from, to| {
                let step = index;
                index += 1;
                if step == commit || Some(step) == rollback {
                    return Err(std::io::Error::other(format!("failed move {step}")));
                }
                std::fs::rename(from, to)
            }).unwrap_err();
            assert!(error.contains(&format!("failed move {commit}")), "{error}");
            assert_eq!(index, commit * 2 + 1);
            if let Some(step) = rollback {
                assert!(error.contains("rollback") && error.contains(&format!("failed move {step}")), "{error}");
                assert!(error.contains(&recovery.display().to_string()) && recovery.is_dir(), "{error}");
            } else {
                assert!(!recovery.exists());
            }
            assert!(!dir.path().join("A.mp3").exists());
            let saved_proof = recovery.join("previous").join("receipt");
            let proof_path = if rollback.is_some() && saved_proof.is_file() { saved_proof } else { receipt };
            assert_eq!(std::fs::read(proof_path).unwrap(), proof, "{error}");
            for (file, original) in old.into_iter().zip(before) {
                let live = dir.path().join(file);
                let saved = recovery.join("previous").join(file);
                let path = if rollback.is_some() && saved.is_file() { saved } else { live };
                assert_eq!(std::fs::read(&path).unwrap(), original, "{file}: {error}");
            }
        }
    }

    /// A project whose engine speaks only library voices starts with one: of its language before another, with its
    /// reference text first when the engine needs it (a voice without it is not left out), a favourite first; none with
    /// an empty library.
    #[test]
    fn a_new_project_gets_a_library_voice_as_the_window_offers_it() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(default_voice(dir.path(), "ru", true), None);
        for (name, lang, favorite, text) in [("Anna", "ru", false, None), ("Bob", "en", true, Some("Hello there.")), ("Vera", "ru", false, Some("Привет."))] {
            voice(dir.path(), name, "wav");
            write_card(dir.path(), name, &VoiceCard { lang: lang.into(), favorite, ..Default::default() }).unwrap();
            if let Some(t) = text {
                write_transcript(dir.path(), name, t).unwrap();
            }
        }
        assert_eq!(default_voice(dir.path(), "ru", true).as_deref(), Some("Vera"), "its language and its text");
        assert_eq!(default_voice(dir.path(), "ru", false).as_deref(), Some("Anna"), "its language is enough");
        assert_eq!(default_voice(dir.path(), "de", true).as_deref(), Some("Bob"), "no voice of German: a favourite with its text");
        std::fs::remove_file(dir.path().join("Vera.txt")).unwrap();
        assert_eq!(default_voice(dir.path(), "ru", true).as_deref(), Some("Anna"), "no Russian voice with its text: one without is not left out");
    }

    /// A quiet reference is measured, levelled to the −20 LUFS a voice added from a file gets with its sound before kept
    /// as the original, and brought back as it was.
    #[test]
    fn a_quiet_reference_is_levelled_and_its_original_kept() {
        let dir = tempfile::tempdir().unwrap();
        let quiet: Vec<f32> = (0..24_000 * 3).map(|i| 0.01 * (i as f32 * 2.0 * std::f32::consts::PI * 220.0 / 24_000.0).sin() * (0.6 + 0.4 * (i as f32 / 4_000.0).sin())).collect();
        crate::audio::wavio::write_mono_f32(&dir.path().join("Тихий.wav"), &quiet, 24_000).unwrap();
        write_card(dir.path(), "Тихий", &VoiceCard::default()).unwrap();
        let before = measure_level(dir.path(), "Тихий").unwrap();
        assert!(before < QUIET_LUFS, "{before}");
        assert_eq!(read_card(dir.path(), "Тихий").unwrap().lufs, Some(before), "kept on the card");
        let after = level_voice(dir.path(), "Тихий").unwrap();
        assert!((after + 20.0).abs() < 1.5, "{after}");
        assert!(original_path(dir.path(), "Тихий").is_some(), "the original is kept");
        restore_original(dir.path(), "Тихий").unwrap();
        assert_eq!(read_card(dir.path(), "Тихий").unwrap().lufs, None, "the original is measured again");
        assert!((measure_level(dir.path(), "Тихий").unwrap() - before).abs() < 0.2);
    }

    /// A reference with too little speech to measure is not levelled: raised to the target its noise would be, so it is
    /// refused untouched, nothing kept as an original.
    #[test]
    fn a_reference_too_quiet_to_measure_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let hiss: Vec<f32> = (0..24_000 * 2).map(|i| 1e-4 * (((i * 7919) % 1000) as f32 / 500.0 - 1.0)).collect();
        crate::audio::wavio::write_mono_f32(&dir.path().join("Шорох.wav"), &hiss, 24_000).unwrap();
        write_card(dir.path(), "Шорох", &VoiceCard::default()).unwrap();
        let before = std::fs::read(dir.path().join("Шорох.wav")).unwrap();
        assert!(level_voice(dir.path(), "Шорох").is_err());
        assert!(std::fs::read(dir.path().join("Шорох.wav")).unwrap() == before, "the sound is as it was");
        assert!(original_path(dir.path(), "Шорох").is_none());
    }

    #[test]
    fn a_pack_voice_gets_its_language_and_gender_from_the_name() {
        let c = guess_card("RU_Female_abramova_oljga");
        assert_eq!((c.lang.as_str(), c.gender.as_str(), c.source.as_str()), ("ru", "female", "pack"));
        assert_eq!(guess_card("Мой голос"), VoiceCard::default());
        let typo = guess_card("RU_Famale_ALEKSANDRA_NAZAROVA");
        assert_eq!((typo.lang.as_str(), typo.gender.as_str()), ("ru", "female"));
        assert_eq!(guess_card("Ru_Male_KlimZhukov").gender, "male");
        assert_eq!(guess_card("RU_MALE_Zadornov(koncert)").gender, "male");
        let worded = guess_card("English_Female2");
        assert_eq!((worded.lang.as_str(), worded.gender.as_str()), ("en", "female"));
        assert_eq!(guess_card("Spanish_Male").lang, "es");
        assert_eq!(guess_card("Some_Thing"), VoiceCard::default());
    }

    #[test]
    fn the_list_carries_transcript_photo_and_card_and_skips_other_files() {
        let d = tempfile::tempdir().unwrap();
        voice(d.path(), "A", "mp3");
        std::fs::write(d.path().join("A.txt"), " привет \n").unwrap();
        std::fs::write(d.path().join("A.png"), b"png").unwrap();
        voice(d.path(), "B", "wav");
        std::fs::write(d.path().join("notes.txt"), "x").unwrap();
        std::fs::create_dir(d.path().join(".originals")).unwrap();
        voice(&d.path().join(".originals"), "B", "mp3");
        let (voices, broken) = list(d.path());
        assert!(broken.is_empty());
        assert_eq!(voices.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["A", "B"]);
        assert_eq!((voices[0].transcript.as_deref(), voices[0].photo.as_deref()), (Some("привет"), Some("png")));
        assert!(voices[1].original && !voices[0].original);
    }

    #[test]
    fn a_broken_card_is_reported_not_hidden() {
        let d = tempfile::tempdir().unwrap();
        voice(d.path(), "A", "wav");
        std::fs::write(d.path().join("A.json"), "{not json").unwrap();
        let (voices, broken) = list(d.path());
        assert!(voices.is_empty());
        assert_eq!(broken[0].0, "A");
    }

    #[test]
    fn source_revision_is_optional_and_not_user_editable() {
        let mut card: VoiceCard = serde_json::from_value(json!({"source":"pack"})).unwrap();
        assert_eq!(card.source_revision, None);
        assert!(serde_json::to_value(&card).unwrap().get("source_revision").is_none());
        card.source_revision = Some("a".repeat(40));
        assert!(apply_patch(&mut card, &json!({"source_revision":"main"})).is_err());
        assert!(apply_patch(&mut card, &json!({"url":"https://example.org"})).is_err());
        let dir = tempfile::tempdir().unwrap();
        write_card(dir.path(), "A", &card).unwrap();
        assert_eq!(read_card(dir.path(), "A").unwrap(), card);
    }

    #[test]
    fn a_patch_takes_known_fields_and_refuses_the_rest() {
        let mut c = VoiceCard::default();
        apply_patch(&mut c, &json!({ "gender": "male", "age": "senior", "lang": "EN", "tags": ["Calm", "calm", " deep "], "favorite": true, "consent": "own" })).unwrap();
        assert_eq!((c.gender.as_str(), c.age.as_str(), c.lang.as_str(), c.favorite, c.consent.as_str()), ("male", "senior", "en", true, "own"));
        assert_eq!(c.tags, ["calm", "deep"]);
        assert!(apply_patch(&mut c, &json!({ "gender": "robot" })).is_err());
        assert!(apply_patch(&mut c, &json!({ "colour": "red" })).unwrap_err().contains("unknown card field"));
        assert!(apply_patch(&mut c, &json!({ "lang": "russian" })).is_err());
        assert_eq!(c.gender, "male", "a refused change leaves the card as it was");
    }

    #[test]
    fn rename_moves_every_file_of_the_voice_and_refuses_a_taken_name() {
        let d = tempfile::tempdir().unwrap();
        voice(d.path(), "A", "mp3");
        std::fs::write(d.path().join("A.txt"), "t").unwrap();
        write_card(d.path(), "A", &VoiceCard { favorite: true, ..Default::default() }).unwrap();
        std::fs::create_dir(d.path().join(".originals")).unwrap();
        voice(&d.path().join(".originals"), "A", "wav");
        voice(d.path(), "B", "wav");
        assert!(rename(d.path(), "A", "B").unwrap_err().contains("already exists"));
        rename(d.path(), "A", "C").unwrap();
        let c = get(d.path(), "C").unwrap();
        assert!(c.card.favorite && c.transcript.is_some() && c.original);
        assert!(get(d.path(), "A").is_err());
    }

    #[test]
    fn a_variant_belongs_to_a_voice_of_its_own_and_follows_it() {
        let d = tempfile::tempdir().unwrap();
        for n in ["Oleg", "Oleg angry", "Anna"] {
            voice(d.path(), n, "wav");
        }
        let variant = |of: &str, name: &str| VoiceCard { variant_of: of.into(), variant: name.into(), ..Default::default() };
        assert!(check_variant(d.path(), "Oleg angry", &variant("Nobody", "angry")).is_err());
        assert!(check_variant(d.path(), "Oleg", &variant("Oleg", "angry")).is_err());
        assert!(check_variant(d.path(), "Oleg angry", &variant("Oleg", "")).is_err());
        check_variant(d.path(), "Oleg angry", &variant("Oleg", "angry")).unwrap();
        write_card(d.path(), "Oleg angry", &variant("Oleg", "angry")).unwrap();
        assert!(check_variant(d.path(), "Anna", &variant("Oleg angry", "x")).unwrap_err().contains("itself a variant"));
        assert!(check_variant(d.path(), "Oleg", &variant("Anna", "x")).unwrap_err().contains("has variants"));
        rename(d.path(), "Oleg", "Oleg K").unwrap();
        assert_eq!(read_card(d.path(), "Oleg angry").unwrap().variant_of, "Oleg K");
        delete(d.path(), "Oleg K").unwrap();
        let left = read_card(d.path(), "Oleg angry").unwrap();
        assert!(left.variant_of.is_empty() && left.variant.is_empty());
    }

    #[test]
    fn rename_keeps_the_word_timings_apart_from_the_card() {
        let d = tempfile::tempdir().unwrap();
        voice(d.path(), "A", "wav");
        write_card(d.path(), "A", &VoiceCard { favorite: true, ..Default::default() }).unwrap();
        write_words(d.path(), "A", &[crate::voices::ref_pick::Word { word: "x".into(), start: 0.0, end: 0.5 }]).unwrap();
        rename(d.path(), "A", "B").unwrap();
        assert!(read_card(d.path(), "B").unwrap().favorite);
        assert_eq!(read_words(d.path(), "B").unwrap().len(), 1);
    }

    #[test]
    fn restoring_brings_back_the_text_kept_with_the_original() {
        let d = tempfile::tempdir().unwrap();
        voice(d.path(), "A", "wav");
        write_transcript(d.path(), "A", "весь текст").unwrap();
        std::fs::create_dir_all(d.path().join(".originals")).unwrap();
        write_transcript(&d.path().join(".originals"), "A", "весь текст").unwrap();
        voice(&d.path().join(".originals"), "A", "mp3");
        write_transcript(d.path(), "A", "кусок").unwrap();
        restore_original(d.path(), "A").unwrap();
        assert_eq!(read_transcript(d.path(), "A").as_deref(), Some("весь текст"));
        assert!(audio_path(d.path(), "A").unwrap().ends_with("A.mp3"));
    }

    #[test]
    fn delete_removes_the_voice_with_its_files() {
        let d = tempfile::tempdir().unwrap();
        voice(d.path(), "A", "wav");
        std::fs::write(d.path().join("A.txt"), "t").unwrap();
        std::fs::write(d.path().join("A.jpg"), b"j").unwrap();
        delete(d.path(), "A").unwrap();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
        assert!(delete(d.path(), "A").is_err());
    }

    #[test]
    fn a_new_photo_replaces_the_old_one_and_a_wrong_type_is_refused() {
        let d = tempfile::tempdir().unwrap();
        voice(d.path(), "A", "wav");
        set_photo(d.path(), "A", b"1", "PNG").unwrap();
        set_photo(d.path(), "A", b"2", "jpeg").unwrap();
        assert_eq!(photo_path(d.path(), "A").unwrap(), d.path().join("A.jpg"));
        assert!(!d.path().join("A.png").exists());
        assert!(set_photo(d.path(), "A", b"3", "gif").is_err());
        assert!(set_photo(d.path(), "Z", b"3", "png").is_err());
    }

    #[test]
    fn a_pack_transcript_named_after_the_audio_file_is_found() {
        let d = tempfile::tempdir().unwrap();
        voice(d.path(), "RU_Female_Cheburashka", "mp3");
        std::fs::write(d.path().join("RU_Female_Cheburashka.MP3.txt"), "Я Чебурашка").unwrap();
        assert_eq!(read_transcript(d.path(), "RU_Female_Cheburashka").as_deref(), Some("Я Чебурашка"));
    }

    #[test]
    fn a_pack_transcript_in_a_lab_file_is_found_and_follows_the_voice() {
        let d = tempfile::tempdir().unwrap();
        voice(d.path(), "English_Female", "wav");
        std::fs::write(d.path().join("English_Female.lab"), "In the ancient land of Eldoria\n").unwrap();
        assert_eq!(read_transcript(d.path(), "English_Female").as_deref(), Some("In the ancient land of Eldoria"));
        write_transcript(d.path(), "English_Female", "Edited").unwrap();
        assert_eq!(read_transcript(d.path(), "English_Female").as_deref(), Some("Edited"), "the person's text comes first");
        rename(d.path(), "English_Female", "Narrator").unwrap();
        assert!(d.path().join("Narrator.lab").is_file());
        write_transcript(d.path(), "Narrator", "").unwrap();
        assert_eq!(read_transcript(d.path(), "Narrator"), None, "a cleared text does not come back from the pack's file");
    }

    #[test]
    fn an_empty_transcript_removes_the_file() {
        let d = tempfile::tempdir().unwrap();
        write_transcript(d.path(), "A", "  слова  ").unwrap();
        assert_eq!(read_transcript(d.path(), "A").as_deref(), Some("слова"));
        write_transcript(d.path(), "A", " ").unwrap();
        assert!(!d.path().join("A.txt").exists());
        write_transcript(d.path(), "A", "").unwrap();
    }

    #[test]
    fn batch_reserves_original_names_and_orphan_sidecars() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        for name in ["Анна", "Анна 2"] {
            voice(a.path(), name, "wav");
            write_transcript(a.path(), name, "incoming").unwrap();
        }
        voice(b.path(), "Анна", "wav");
        write_transcript(b.path(), "Анна", "local").unwrap();
        voice(b.path(), "АННА 3", "jpg");
        let bytes = crate::voices::http::export_zip(a.path(), &["Анна".into(), "Анна 2".into()]).unwrap();
        let (added, same) = crate::voices::http::import_zip_mapped(b.path(), &bytes).unwrap();
        assert!(same.is_empty());
        assert_eq!(added, [("Анна".into(), "Анна 4".into()), ("Анна 2".into(), "Анна 2".into())]);
        assert_eq!(read_transcript(b.path(), "Анна").unwrap(), "local");
        assert_eq!(read_transcript(b.path(), "Анна 4").unwrap(), "incoming");
        assert_eq!(free_name(b.path(), "анна"), "анна 5");
        let (_, same) = crate::voices::http::import_zip_mapped(a.path(), &bytes).unwrap();
        assert_eq!(same, ["Анна", "Анна 2"]);
    }

    #[test]
    fn free_names_count_up() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(free_name(d.path(), "Голос"), "Голос");
        voice(d.path(), "Голос", "wav");
        voice(d.path(), "Голос 2", "mp3");
        assert_eq!(free_name(d.path(), "Голос"), "Голос 3");
    }

    /// The library shows a voice by its file's name: the name with brackets of a pack voice must be the name that
    /// every operation takes, while a name that turns into a path is refused.
    #[test]
    fn a_voice_is_named_by_its_file_with_brackets_and_all() {
        assert_eq!(check_name("RU_MALE_Zadornov(koncert)").unwrap(), "RU_MALE_Zadornov(koncert)");
        assert_eq!(check_name("  Анна  ").unwrap(), "Анна");
        for bad in ["", "  ", ".", "..", "a/b", "a\\b", "D:outside", "a:b", "a\u{1}b"] {
            assert!(check_name(bad).is_err(), "{bad:?} is not a voice name");
        }
    }

    /// A voice of the pack whose name has brackets is deleted under the name the library lists it by, with every file
    /// of it: this is the report of the pack voice that could not be deleted.
    #[test]
    fn a_pack_voice_is_deleted_under_the_name_the_library_shows() {
        let d = tempfile::tempdir().unwrap();
        let name = "RU_MALE_Zadornov(koncert)";
        voice(d.path(), name, "mp3");
        std::fs::write(d.path().join(format!("{name}.txt")), b"text").unwrap();
        std::fs::write(d.path().join(format!("{name}.words.json")), b"{}").unwrap();
        write_card(d.path(), name, &VoiceCard::default()).unwrap();
        assert!(audio_path(d.path(), name).is_some());
        delete(d.path(), name).unwrap();
        assert!(audio_path(d.path(), name).is_none(), "the audio is gone");
        let left: Vec<String> = std::fs::read_dir(d.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert!(left.is_empty(), "every file of the voice is gone, left: {left:?}");
    }
}
