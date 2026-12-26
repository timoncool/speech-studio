//! Голоса-персоны. Голос — файл `voices/<имя>.<wav|mp3|flac|m4a|ogg>` с транскриптом рефа `<имя>.txt` рядом (формат
//! Dub Studio и войспака: такие папки читаются как есть). Карточка персоны — `<имя>.json`, фото — `<имя>.<jpg|png|webp>`.
//! Голоса без карточки получают её по имени (`RU_Female_…` войспака: язык и пол).
//! Исходник голоса до очистки хранится в `voices/.originals/`, чтобы очистку можно было отменить.

use std::{io, path::{Path, PathBuf}};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::platform::fs::write_atomic;

pub const AUDIO_EXTS: [&str; 5] = ["wav", "mp3", "flac", "m4a", "ogg"];
pub const PHOTO_EXTS: [&str; 3] = ["jpg", "png", "webp"];
const ORIGINALS: &str = ".originals";
const WORK: &str = ".work";

// Renames, restores and trims must not interleave with the final source check and publication.
pub(super) static AUDIO_COMMIT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Временный WAV для звука, который пишет ffmpeg: формат он берёт из расширения, поэтому `.wav` в конце, а папка
/// служебная, чтобы недописанный файл не попал в список голосов.
fn staging_wav(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let work = dir.join(WORK);
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    Ok(work.join(format!("{name}-{}.wav", uuid::Uuid::new_v4().simple())))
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
    /// Commit of the cloud catalog that supplied this installed voice, when applicable.
    pub source_revision: String,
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
            source_revision: String::new(),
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
    pub audio_revision: String,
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
    with_ext(dir, name, &AUDIO_EXTS).map(|(p, _)| p)
}

pub fn photo_path(dir: &Path, name: &str) -> Option<PathBuf> {
    with_ext(dir, name, &PHOTO_EXTS).map(|(p, _)| p)
}

pub fn original_path(dir: &Path, name: &str) -> Option<PathBuf> {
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
    let p = dir.join(format!("{name}.json"));
    match std::fs::read_to_string(&p) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(guess_card(name)),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

pub fn write_card(dir: &Path, name: &str, card: &VoiceCard) -> Result<(), String> {
    let text = serde_json::to_string_pretty(card).map_err(|e| e.to_string())?;
    write_atomic(&dir.join(format!("{name}.json")), text.as_bytes())
}

pub(super) fn normalize_reference(src: &Path, dst: &Path) -> Result<(), String> {
    crate::audio::media::loudnorm(src, dst, -20.0, -2.0, 11.0)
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
pub fn read_transcript(dir: &Path, name: &str) -> Option<String> {
    transcript_files(name).into_iter().find_map(|file| std::fs::read_to_string(dir.join(file)).ok())
        .map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

fn transcript_files(name: &str) -> Vec<String> {
    let doubled = AUDIO_EXTS.iter().flat_map(|e| [format!("{name}.{e}.txt"), format!("{name}.{}.txt", e.to_ascii_uppercase())]);
    std::iter::once(format!("{name}.txt")).chain(doubled).chain([format!("{name}.lab")]).collect()
}

pub(super) fn edit_transcript(dir: &Path, name: &str, text: &str) -> Result<Voice, String> {
    let _guard = AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
    audio_path(dir, name).ok_or_else(|| t!("voice-missing", name = name.to_string()))?;
    let mut card = read_card(dir, name)?;
    card.transcript_auto = false;
    let stage = tempfile::tempdir_in(dir).map_err(|e| e.to_string())?;
    write_card(stage.path(), name, &card)?;
    write_transcript(stage.path(), name, text)?;
    let mut changes = vec![format!("{name}.json")];
    if text.trim().is_empty() {
        changes.extend(transcript_files(name));
    } else {
        changes.push(format!("{name}.txt"));
    }
    publish_voice(dir, stage, changes)?;
    get(dir, name)
}

/// Транскрипт рефа: пустой текст убирает файл (движок клонирует без текста рефа) вместе с `.lab` войспака, который
/// иначе вернул бы старый текст.
pub fn write_transcript(dir: &Path, name: &str, text: &str) -> Result<(), String> {
    let p = dir.join(format!("{name}.txt"));
    let text = text.trim();
    if text.is_empty() {
        for p in transcript_files(name).into_iter().map(|file| dir.join(file)) {
            match std::fs::remove_file(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{}: {e}", p.display())),
                _ => {}
            }
        }
        return Ok(());
    }
    write_atomic(&p, text.as_bytes())
}

pub(crate) struct AudioRevision {
    ext: String,
    bytes: u64,
    nanos: u128,
}

impl AudioRevision {
    fn cache_key(&self) -> String {
        format!("{}-{}-{}", self.ext, self.bytes, self.nanos)
    }

    pub(crate) fn seconds_revision(&self) -> (String, u64) {
        let seconds = (self.nanos / 1_000_000_000) as u64;
        (format!("{}|{seconds}", self.bytes), seconds)
    }

    pub(crate) fn synthesis_key(&self) -> String {
        // Preserve old WAV keys only where whole seconds already describe the exact timestamp.
        if self.ext == "wav" && self.nanos % 1_000_000_000 == 0 {
            self.seconds_revision().0
        } else {
            self.cache_key()
        }
    }
}

pub(crate) fn audio_revision(audio: &Path) -> Result<AudioRevision, String> {
    let meta = audio.metadata().map_err(|e| format!("{}: {e}", audio.display()))?;
    audio_revision_from_metadata(audio, &meta)
}

fn audio_revision_from_metadata(audio: &Path, meta: &std::fs::Metadata) -> Result<AudioRevision, String> {
    let modified = meta.modified().map_err(|e| format!("{}: {e}", audio.display()))?;
    let stamp = modified.duration_since(std::time::UNIX_EPOCH).unwrap_or_else(|e| e.duration());
    let ext = audio.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    Ok(AudioRevision { ext, bytes: meta.len(), nanos: stamp.as_nanos() })
}

pub(super) struct ReferenceSnapshot {
    audio: PathBuf,
    file: std::fs::File,
    captured_len: u64,
    captured_modified: std::time::SystemTime,
    pub voice: Voice,
    pub words: Option<Vec<crate::voices::ref_pick::Word>>,
}

impl ReferenceSnapshot {
    pub(super) fn path(&self) -> &Path {
        &self.audio
    }

    /// The selected voice name may now resolve to a different file. Copy from the opened file,
    /// not from the path; reserve at most the length observed on that handle. The publication lock
    /// was released before the copy or any decoding.
    pub(super) fn stage_audio(&mut self, work: &Path) -> Result<tempfile::NamedTempFile, String> {
        let mut stage = tempfile::Builder::new().prefix("ref-source-").suffix(&format!(".{}", self.voice.audio))
            .tempfile_in(work).map_err(|e| e.to_string())?;
        self.read_audio(stage.as_file_mut())?;
        Ok(stage)
    }

    pub(super) fn sha256(&mut self) -> Result<String, String> {
        use sha2::Digest;
        struct ShaWriter(sha2::Sha256);
        impl io::Write for ShaWriter {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.update(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }
        let mut output = ShaWriter(sha2::Sha256::new());
        self.read_audio(&mut output)?;
        Ok(output.0.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
    }

    fn read_audio(&mut self, output: &mut impl io::Write) -> Result<(), String> {
        use io::{Read, Seek};
        let initial = self.file.metadata().map_err(|e| e.to_string())?;
        let initial_time = initial.modified().map_err(|e| e.to_string())?;
        if initial.len() != self.captured_len || initial_time != self.captured_modified {
            return Err(t!("voice-ref-source-changed"));
        }
        self.file.rewind().map_err(|e| e.to_string())?;
        let mut remaining = initial.len();
        let mut data = [0; 65536];
        while remaining != 0 {
            crate::jobs::check_cancelled()?;
            let n = remaining.min(data.len() as u64) as usize;
            self.file.read_exact(&mut data[..n]).map_err(|e| e.to_string())?;
            output.write_all(&data[..n]).map_err(|e| e.to_string())?;
            remaining -= n as u64;
        }
        let after = self.file.metadata().map_err(|e| e.to_string())?;
        if after.len() != initial.len() || after.modified().map_err(|e| e.to_string())? != initial_time {
            return Err("voice audio changed during the read; retry".into());
        }
        Ok(())
    }
}

pub(super) fn reference_snapshot(
    dir: &Path,
    name: &str,
    _guard: &std::sync::MutexGuard<'_, ()>,
) -> Result<ReferenceSnapshot, String> {
    let voice = get(dir, name)?;
    let audio = dir.join(format!("{name}.{}", voice.audio));
    let file = std::fs::File::open(&audio).map_err(|e| e.to_string())?;
    let captured = file.metadata().map_err(|e| e.to_string())?;
    let captured_len = captured.len();
    let captured_modified = captured.modified().map_err(|e| e.to_string())?;
    if audio_revision_from_metadata(&audio, &captured)?.cache_key() != voice.audio_revision {
        return Err(t!("voice-ref-source-changed"));
    }
    // Never follow a different name later, even when the file is unlinked or renamed.
    Ok(ReferenceSnapshot { audio, file, captured_len, captured_modified, voice, words: read_words(dir, name) })
}

pub fn get(dir: &Path, name: &str) -> Result<Voice, String> {
    let (audio, ext) = with_ext(dir, name, &AUDIO_EXTS).ok_or_else(|| format!("no voice named {name}"))?;
    let card = read_card(dir, name)?;
    let revision = audio_revision(&audio)?;
    Ok(Voice {
        audio_revision: revision.cache_key(),
        name: name.to_string(),
        audio: ext,
        size: revision.bytes,
        transcript: read_transcript(dir, name),
        photo: with_ext(dir, name, &PHOTO_EXTS).map(|(_, e)| e),
        original: original_path(dir, name).is_some(),
        quiet: card.lufs.is_some_and(|l| l < QUIET_LUFS),
        card,
    })
}

/// Все голоса папки по имени; голос с испорченной карточкой попадает в `broken` с причиной.
pub fn list(dir: &Path) -> (Vec<Voice>, Vec<(String, String)>) {
    let mut names = std::collections::BTreeSet::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
            if p.is_file() && AUDIO_EXTS.contains(&ext.as_str()) {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    names.insert(stem.to_string());
                }
            }
        }
    }
    let mut voices = Vec::new();
    let mut broken = Vec::new();
    for n in names {
        match get(dir, &n) {
            Ok(v) => voices.push(v),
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
fn sidecars(dir: &Path, name: &str) -> Vec<(PathBuf, String)> {
    let mut suffixes: Vec<String> = AUDIO_EXTS.iter().chain(PHOTO_EXTS.iter()).chain(["txt", "lab", "json", "words.json"].iter()).map(|e| format!(".{e}")).collect();
    suffixes.extend(AUDIO_EXTS.iter().flat_map(|e| [format!(".{e}.txt"), format!(".{}.txt", e.to_ascii_uppercase())]));
    let mut all = Vec::new();
    for folder in [dir.to_path_buf(), dir.join(ORIGINALS)] {
        for suffix in &suffixes {
            let p = folder.join(format!("{name}{suffix}"));
            if p.is_file() {
                all.push((p, suffix.clone()));
            }
        }
    }
    all
}

pub fn rename(dir: &Path, from: &str, to: &str) -> Result<(), String> {
    let _guard = AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
    if to.is_empty() {
        return Err("the new name is empty".into());
    }
    if from == to {
        return Ok(());
    }
    audio_path(dir, from).ok_or_else(|| format!("no voice named {from}"))?;
    if audio_path(dir, to).is_some() {
        return Err(format!("a voice named {to} already exists"));
    }
    for (p, suffix) in sidecars(dir, from) {
        let target = p.with_file_name(format!("{to}{suffix}"));
        std::fs::rename(&p, &target).map_err(|e| format!("{} -> {}: {e}", p.display(), target.display()))?;
    }
    relink_variants(dir, from, Some(to))
}

/// The variants of `parent` follow it to its new name, or become voices of their own when it is gone.
fn relink_variants(dir: &Path, parent: &str, to: Option<&str>) -> Result<(), String> {
    let (voices, _) = list(dir);
    for v in voices.iter().filter(|v| v.card.variant_of == parent) {
        let mut card = v.card.clone();
        card.variant_of = to.unwrap_or_default().to_string();
        if to.is_none() {
            card.variant.clear();
        }
        write_card(dir, &v.name, &card)?;
    }
    Ok(())
}

/// A variant points at a voice of its own that exists, and a voice with variants is not one itself.
pub fn check_variant(dir: &Path, name: &str, card: &VoiceCard) -> Result<(), String> {
    if card.variant_of.is_empty() {
        return Ok(());
    }
    if card.variant_of == name {
        return Err("a voice cannot be a variant of itself".into());
    }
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
    let _guard = AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
    audio_path(dir, name).ok_or_else(|| format!("no voice named {name}"))?;
    for (p, _) in sidecars(dir, name) {
        std::fs::remove_file(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    relink_variants(dir, name, None)
}

pub fn set_photo(dir: &Path, name: &str, bytes: &[u8], ext: &str) -> Result<(), String> {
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
    let base = if base.is_empty() { "Voice".to_string() } else { base.to_string() };
    if audio_path(dir, &base).is_none() {
        return base;
    }
    (2..).map(|i| format!("{base} {i}")).find(|n| audio_path(dir, n).is_none()).expect("an unused name")
}

/// Новый голос из звукового файла: WAV с громкостью рефа -20 LUFS (пик -2 dBTP), под свободным именем.
pub fn import_audio(dir: &Path, base: &str, src: &Path, card: VoiceCard) -> Result<String, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let stage = tempfile::tempdir_in(dir).map_err(|e| e.to_string())?;
    let wav = stage.path().join("audio.wav");
    crate::audio::media::loudnorm(src, &wav, -20.0, -2.0, 11.0)?;
    let _guard = AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
    let name = free_name(dir, base);
    let target = format!("{name}.wav");
    if target != "audio.wav" {
        std::fs::rename(wav, stage.path().join(&target)).map_err(|e| e.to_string())?;
    }
    write_card(stage.path(), &name, &card)?;
    publish_voice(dir, stage, vec![format!("{name}.json"), target])?;
    Ok(name)
}

pub(super) fn import_reference(dir: &Path, base: &str, src: &Path, card: VoiceCard, text: &str, words: &[crate::voices::ref_pick::Word], verify: impl FnOnce() -> Result<(), String>) -> Result<Voice, String> {
    let stage = tempfile::tempdir_in(dir.join(".work")).map_err(|e| e.to_string())?;
    let staged = import_audio(stage.path(), "reference", src, card)?;
    write_transcript(stage.path(), &staged, text)?;
    let mut aligned = words.to_vec();
    if crate::voices::ref_pick::cjk_timed_reference(words) {
        let error = || t!("voice-ref-incomplete-timed-window");
        let raw = hound::WavReader::open(src).map_err(|_| error())?;
        let final_wav = hound::WavReader::open(stage.path().join(format!("{staged}.wav"))).map_err(|_| error())?;
        let raw_seconds = f64::from(raw.duration()) / f64::from(raw.spec().sample_rate);
        let seconds = f64::from(final_wav.duration()) / f64::from(final_wav.spec().sample_rate);
        let frame = 1.0 / f64::from(final_wav.spec().sample_rate);
        if (seconds - raw_seconds).abs() > frame + crate::voices::ref_pick::TIME_EPS
            || aligned.iter().any(|w| w.end > seconds + frame + crate::voices::ref_pick::TIME_EPS) {
            return Err(error());
        }
        for word in &mut aligned {
            word.end = word.end.min(seconds);
            if word.end <= word.start {
                return Err(error());
            }
        }
    }
    write_words(stage.path(), &staged, &aligned)?;
    let _guard = AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
    verify()?;
    let name = free_name(dir, base);
    let mut published = Vec::new();
    let mut publish = || -> Result<(), String> {
        for suffix in [".json", ".txt", ".words.json", ".wav"] {
            let path = dir.join(format!("{name}{suffix}"));
            let mut src = std::fs::File::open(stage.path().join(format!("{staged}{suffix}"))).map_err(|e| e.to_string())?;
            let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
            std::io::copy(&mut src, &mut tmp).map_err(|e| e.to_string())?;
            tmp.persist_noclobber(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            published.push(path);
        }
        Ok(())
    };
    if let Err(mut error) = publish() {
        for path in published {
            if let Err(cleanup) = std::fs::remove_file(&path) {
                error.push_str(&format!(" {}: {cleanup}", path.display()));
            }
        }
        return Err(error);
    }
    get(dir, &name)
}

/// Заменить звук голоса очищенным, сохранив исходник в `.originals` (только первый: повторная очистка не
/// затирает настоящий исходник уже очищенным звуком).
pub fn replace_with_cleaned(dir: &Path, name: &str, cleaned: &Path, expected: &str) -> Result<String, String> {
    replace_audio(dir, name, cleaned, expected, true)
}

/// A reference quieter than this (LUFS) is offered to be levelled: 6 dB under the −20 a voice added from a file gets.
pub const QUIET_LUFS: f64 = -26.0;

/// The voice's sound brought to the reference loudness (−20 LUFS, as a voice added from a file), its sound before kept in
/// `.originals` as a cleaning keeps it. Answers the loudness it has now. A sound with too little speech to measure is
/// refused untouched: raised to the target, its noise would be.
pub fn level_voice(dir: &Path, name: &str) -> Result<f64, String> {
    measure_level(dir, name)?;
    let audio = audio_path(dir, name).ok_or_else(|| format!("no voice named {name}"))?;
    let work = tempfile::Builder::new().prefix("level-").tempdir().map_err(|e| e.to_string())?;
    let source = work.path().join(audio.file_name().expect("a file name"));
    std::fs::copy(&audio, &source).map_err(|e| format!("{}: {e}", source.display()))?;
    let expected = super::ref_selection::source_hash(&source)?;
    replace_audio(dir, name, &source, &expected, false)?;
    measure_level(dir, name)
}

/// The voice's loudness (LUFS of its reference), measured and kept on its card.
pub fn measure_level(dir: &Path, name: &str) -> Result<f64, String> {
    let audio = audio_path(dir, name).ok_or_else(|| format!("no voice named {name}"))?;
    let expected = super::ref_selection::source_hash(&audio)?;
    let work = tempfile::Builder::new().prefix("lufs-").tempdir().map_err(|e| e.to_string())?;
    let wav = work.path().join("ref.wav");
    crate::audio::media::extract_audio(&audio, &wav, 24_000, 1)?;
    let (x, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
    let lufs = crate::audio::loudness::integrated_lufs(&x, sr).ok_or_else(|| t!("media-loudnorm-silent"))?;
    let lufs = (lufs * 10.0).round() / 10.0;
    let _guard = AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
    if audio_path(dir, name).as_ref() != Some(&audio) || super::ref_selection::source_hash(&audio)? != expected {
        return Err(t!("voice-ref-source-changed"));
    }
    let mut card = read_card(dir, name)?;
    card.lufs = Some(lufs);
    write_card(dir, name, &card)?;
    Ok(lufs)
}

/// The voice's sound replaced by `src` brought to −20 LUFS, the first sound it had kept in `.originals`.
fn replace_audio(dir: &Path, name: &str, src: &Path, expected: &str, cleaned: bool) -> Result<String, String> {
    let audio = audio_path(dir, name).ok_or_else(|| format!("no voice named {name}"))?;
    let target = dir.join(format!("{name}.wav"));
    let part = staging_wav(dir, name)?;
    if let Err(e) = crate::audio::media::loudnorm(src, &part, -20.0, -2.0, 11.0) {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    let staged = tempfile::TempPath::try_from_path(&part).map_err(|e| e.to_string())?;
    let _guard = AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
    crate::jobs::check_cancelled()?;
    let mut card = read_card(dir, name)?;
    if audio_path(dir, name).as_ref() != Some(&audio) || super::ref_selection::source_hash(&audio)? != expected {
        return Err(t!("voice-ref-source-changed"));
    }
    let stage = tempfile::tempdir_in(dir).map_err(|e| e.to_string())?;
    let wav = format!("{name}.wav");
    staged.persist(stage.path().join(&wav)).map_err(|e| e.to_string())?;
    let mut changes = Vec::new();
    let new_hash = super::ref_selection::source_hash(&stage.path().join(&wav))?;
    stage_original(dir, stage.path(), name, &audio, expected, &mut changes)?;
    changes.push(wav);
    if audio != target {
        changes.push(audio.file_name().unwrap().to_string_lossy().into_owned());
    }
    card.cleaned |= cleaned;
    card.lufs = None;
    card.duration_s = None;
    write_card(stage.path(), name, &card)?;
    changes.push(format!("{name}.json"));
    publish_voice(dir, stage, changes)?;
    Ok(new_hash)
}

pub fn read_words(dir: &Path, name: &str) -> Option<Vec<crate::voices::ref_pick::Word>> {
    std::fs::read_to_string(dir.join(format!("{name}.words.json"))).ok().and_then(|t| serde_json::from_str(&t).ok())
}

pub(super) fn read_original_words(dir: &Path, name: &str) -> Option<Vec<crate::voices::ref_pick::Word>> {
    read_words(&dir.join(ORIGINALS), name)
}

pub fn write_words(dir: &Path, name: &str, words: &[crate::voices::ref_pick::Word]) -> Result<(), String> {
    let text = serde_json::to_string(words).map_err(|e| e.to_string())?;
    write_atomic(&dir.join(format!("{name}.words.json")), text.as_bytes())
}

fn stage_original(dir: &Path, stage: &Path, name: &str, audio: &Path, hash: &str, changes: &mut Vec<String>) -> Result<(), String> {
    for root in [dir, stage] {
        std::fs::create_dir_all(root.join(ORIGINALS)).map_err(|e| e.to_string())?;
    }
    if original_path(dir, name).is_none() {
        let file = format!("{ORIGINALS}/{}", audio.file_name().unwrap().to_string_lossy());
        std::fs::copy(audio, stage.join(&file)).map_err(|e| e.to_string())?;
        if super::ref_selection::source_hash(&stage.join(&file))? != hash {
            return Err(t!("voice-ref-source-changed"));
        }
        changes.push(file);
        stage_original_text(dir, stage, name, changes)?;
    }
    Ok(())
}

// Keep an empty file when there was no transcript, so restore removes the clip's text.
fn stage_original_text(dir: &Path, stage: &Path, name: &str, changes: &mut Vec<String>) -> Result<(), String> {
    let text = format!("{ORIGINALS}/{name}.txt");
    if !dir.join(&text).try_exists().map_err(|e| e.to_string())? {
        let source = transcript_files(name).into_iter().map(|file| dir.join(file)).find(|p| p.is_file());
        let bytes = source.map(std::fs::read).transpose().map_err(|e| e.to_string())?.unwrap_or_default();
        std::fs::write(stage.join(&text), bytes).map_err(|e| e.to_string())?;
        changes.push(text);
    }
    let words = format!("{ORIGINALS}/{name}.words.json");
    if !dir.join(&words).try_exists().map_err(|e| e.to_string())? {
        let source = dir.join(format!("{name}.words.json"));
        if source.try_exists().map_err(|e| e.to_string())? {
            std::fs::copy(source, stage.join(&words)).map_err(|e| e.to_string())?;
        } else {
            std::fs::write(stage.join(&words), []).map_err(|e| e.to_string())?;
        }
        changes.push(words);
    }
    Ok(())
}

#[derive(PartialEq)]
pub(super) struct TranscriptSource {
    pub audio: PathBuf,
    pub(super) hash: String,
    text: Option<String>,
    words: Option<Vec<u8>>,
    pub lang: String,
    automatic: bool,
}

impl TranscriptSource {
    pub fn snapshot(dir: &Path, name: &str) -> Result<Self, String> {
        let _guard = AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
        Self::read(dir, name)
    }

    fn read(dir: &Path, name: &str) -> Result<Self, String> {
        let audio = audio_path(dir, name).ok_or_else(|| t!("voice-missing", name = name.to_string()))?;
        let card = read_card(dir, name)?;
        let words = match std::fs::read(dir.join(format!("{name}.words.json"))) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        Ok(Self { hash: super::ref_selection::source_hash(&audio)?, audio,
            text: read_transcript(dir, name), words, lang: card.lang, automatic: card.transcript_auto })
    }

    pub(super) fn validate(&self, dir: &Path, name: &str) -> Result<(), String> {
        if *self == Self::snapshot(dir, name)? { Ok(()) } else { Err(t!("voice-ref-source-changed")) }
    }

    pub fn commit(&self, dir: &Path, name: &str, text: Option<&str>, words: &[crate::voices::ref_pick::Word]) -> Result<(), String> {
        let _guard = AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
        if *self != Self::read(dir, name)? {
            return Err(t!("voice-ref-source-changed"));
        }
        let stage = tempfile::tempdir_in(dir).map_err(|e| e.to_string())?;
        write_words(stage.path(), name, words)?;
        let mut changes = vec![format!("{name}.words.json")];
        if let Some(text) = text {
            let mut card = read_card(dir, name)?;
            card.transcript_auto = true;
            write_card(stage.path(), name, &card)?;
            write_transcript(stage.path(), name, text)?;
            changes.extend([format!("{name}.json"), format!("{name}.txt")]);
        }
        publish_voice(dir, stage, changes)
    }
}

// A missing staged file means removal. Move originals aside on the same volume so rollback
// preserves both file identity and timestamps, including when the audio extension changes.
fn publish_voice(dir: &Path, stage: tempfile::TempDir, changes: Vec<String>) -> Result<(), String> {
    crate::jobs::check_cancelled()?;
    let backup = stage.path().join("previous");
    std::fs::create_dir(&backup).map_err(|e| e.to_string())?;
    let mut undo = Vec::new();
    let publish = || -> std::io::Result<()> {
        for file in changes {
            let target = dir.join(&file);
            let source = stage.path().join(&file);
            let old = backup.join(undo.len().to_string());
            let exists = target.try_exists()?;
            if exists {
                if !target.is_file() {
                    return Err(std::io::Error::other(format!("{} is not a file", target.display())));
                }
                std::fs::rename(&target, &old)?;
            }
            undo.push((target.clone(), exists.then_some(old)));
            if source.try_exists()? {
                std::fs::rename(source, target)?;
            }
        }
        Ok(())
    };
    if let Err(error) = publish() {
        let mut message = error.to_string();
        let mut failed = false;
        for (path, old) in undo.into_iter().rev() {
            let result = match old {
                Some(saved) => std::fs::rename(saved, &path),
                None => match std::fs::remove_file(&path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    other => other,
                },
            };
            if let Err(e) = result {
                failed = true;
                message.push_str(&format!("; rollback {}: {e}", path.display()));
            }
        }
        if failed {
            message.push_str(&format!("; recovery files: {}", stage.keep().display()));
        }
        return Err(message);
    }
    Ok(())
}

/// Оставить от рефа кусок `start..end`: звук обрезается, текст и тайминги — по словам куска; исходник со всем
/// его текстом остаётся в `.originals`.
pub fn apply_ref(dir: &Path, name: &str, start: f64, end: f64, expected: Option<&str>, revision: Option<&str>, displayed: Option<&str>) -> Result<(), String> {
    let _guard = AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
    if !(end.is_finite() && start >= 0.0 && end > start) {
        return Err(format!("bad window {start}..{end}"));
    }
    let audio = audio_path(dir, name).ok_or_else(|| format!("no voice named {name}"))?;
    let mut card = read_card(dir, name)?;
    let hash = super::ref_selection::source_hash(&audio)?;
    if expected.is_some_and(|e| e != hash) || (displayed.is_some() && displayed != Some(audio_revision(&audio)?.cache_key().as_str())) {
        return Err(t!("voice-ref-source-changed"));
    }
    if let Some(revision) = revision {
        if super::ref_selection::source_revision(dir, name, &audio, &hash)? != revision {
            return Err(t!("voice-ref-source-changed"));
        }
    }
    let duration = crate::audio::media::duration(&audio)?;
    if start >= duration || end > duration + 0.001 {
        return Err(format!("window {start}..{end} outside recording of {duration}s"));
    }
    use crate::voices::ref_pick;
    let words = read_words(dir, name).ok_or_else(|| format!("{name} has no word timings: recognise its text first"))?;
    let unsafe_window = || t!("voice-ref-incomplete-timed-window");
    // Only the revision-bound automatic CJK selection promises whole units.
    // The waveform's manual trim (and the older non-CJK workflow) stay unchanged.
    let selected = if revision.is_some() && ref_pick::cjk_timed_reference(&words) {
        if expected.is_none() {
            return Err(t!("voice-ref-source-changed"));
        }
        // ffprobe container seconds and resampled timing may differ by <1 ms.
        ref_pick::whole_words_in(&words, duration + 0.001, start, end).ok_or_else(unsafe_window)?;
        true
    } else {
        false
    };
    let stage = tempfile::tempdir_in(dir).map_err(|e| e.to_string())?;
    let wav = format!("{name}.wav");
    let staged_wav = stage.path().join(&wav);
    if !selected && (end * 1000.).round() <= (start * 1000.).round() {
        return Err(format!("bad window {start}..{end}"));
    }
    let inside = if selected {
        crate::audio::media::trim_timed_ref(&audio, &staged_wav, start, end)?;
        ref_pick::measured_words(&words, duration + 0.001, start, end, &staged_wav, crate::audio::media::audio_rate(&audio)?)?
    } else {
        crate::audio::media::trim_ref(&audio, &staged_wav, start, end)?;
        ref_pick::words_within(&words, start, end)
    };
    card.duration_s = None;
    card.lufs = None;
    write_card(stage.path(), name, &card)?;
    write_words(stage.path(), name, &inside)?;
    let text = if revision.is_some() && ref_pick::cjk_timed_reference(&words) {
        ref_pick::join_reference_words(inside.iter().map(|w| w.word.as_str()))
    } else {
        inside.iter().map(|w| w.word.trim()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
    };
    write_transcript(stage.path(), name, &text)?;
    let mut changes = Vec::new();
    stage_original(dir, stage.path(), name, &audio, &hash, &mut changes)?;
    changes.extend([wav.clone(), format!("{name}.json"), format!("{name}.words.json"), format!("{name}.txt")]);
    if audio != dir.join(wav) {
        changes.push(audio.file_name().unwrap().to_string_lossy().into_owned());
    }
    if text.is_empty() {
        changes.extend(transcript_files(name).into_iter().skip(1));
    }
    publish_voice(dir, stage, changes)
}

/// Вернуть исходник вместо очищенного звука.
pub fn restore_original(dir: &Path, name: &str) -> Result<(), String> {
    let _guard = AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
    let orig = original_path(dir, name).ok_or_else(|| format!("{name} has no original kept"))?;
    let mut card = read_card(dir, name)?;
    card.cleaned = false;
    card.duration_s = None;
    card.lufs = None;
    let stage = tempfile::tempdir_in(dir).map_err(|e| e.to_string())?;
    let file = orig.file_name().unwrap().to_string_lossy().into_owned();
    std::fs::copy(&orig, stage.path().join(&file)).map_err(|e| e.to_string())?;
    let mut changes = vec![format!("{ORIGINALS}/{file}"), file.clone()];
    if let Some(cur) = audio_path(dir, name).filter(|cur| *cur != dir.join(&file)) {
        changes.push(cur.file_name().unwrap().to_string_lossy().into_owned());
    }
    for suffix in [".txt", ".words.json"] {
        let kept = format!("{ORIGINALS}/{name}{suffix}");
        let dest = format!("{name}{suffix}");
        if dir.join(&kept).try_exists().map_err(|e| e.to_string())? {
            if std::fs::metadata(dir.join(&kept)).map_err(|e| e.to_string())?.len() > 0 {
                std::fs::copy(dir.join(&kept), stage.path().join(&dest)).map_err(|e| e.to_string())?;
            } else if suffix == ".txt" {
                changes.extend(transcript_files(name).into_iter().skip(1));
            }
            changes.extend([kept, dest]);
        }
    }
    write_card(stage.path(), name, &card)?;
    changes.push(format!("{name}.json"));
    publish_voice(dir, stage, changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_snapshot_rejects_in_place_edits_before_staging() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let audio = dir.join("Actor.wav");
        std::fs::write(&audio, b"selected bytes").unwrap();
        let mut reference = reference_snapshot(dir, "Actor", &AUDIO_COMMIT.lock().unwrap()).unwrap();
        std::fs::write(&audio, b"new bytes with a different length").unwrap();
        assert!(reference.stage_audio(dir).is_err());
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
    }

    #[test]
    fn opened_voice_reference_cannot_follow_a_reclaimed_name() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        std::fs::write(dir.join("Actor.wav"), b"the originally selected bytes").unwrap();
        std::fs::write(dir.join("Actor.txt"), "original transcript").unwrap();
        let mut reference = reference_snapshot(dir, "Actor", &AUDIO_COMMIT.lock().unwrap()).unwrap();
        let hash = reference.sha256().unwrap();
        // Simulate ordinary rename/removal followed by a new file under the old flat name.
        std::fs::rename(dir.join("Actor.wav"), dir.join("Renamed.wav")).unwrap();
        std::fs::write(dir.join("Actor.wav"), b"a newly claimed name").unwrap();
        std::fs::write(dir.join("Actor.txt"), "new transcript").unwrap();
        assert_eq!(reference.voice.transcript.as_deref(), Some("original transcript"));
        let frozen = reference.stage_audio(dir).unwrap();
        assert_eq!(std::fs::read(frozen.path()).unwrap(), b"the originally selected bytes");
        assert_eq!(reference.sha256().unwrap(), hash);
        let mut new_reference = reference_snapshot(dir, "Actor", &AUDIO_COMMIT.lock().unwrap()).unwrap();
        assert_ne!(new_reference.sha256().unwrap(), hash);
        assert_eq!(new_reference.voice.transcript.as_deref(), Some("new transcript"));
    }
    use serde_json::json;

    #[test]
    fn failed_publication_restores_all_preceding_files() {
        let dir = tempfile::tempdir().unwrap();
        let names = ["A.wav", "A.json", "A.words.json", "A.txt"];
        for bad in 1..names.len() {
            let stage = tempfile::tempdir_in(dir.path()).unwrap();
            for (i, name) in names.iter().enumerate() {
                let path = dir.path().join(name);
                if i == bad { std::fs::create_dir(path).unwrap(); }
                else { std::fs::write(path, b"old").unwrap(); }
                std::fs::write(stage.path().join(name), b"new").unwrap();
            }
            assert!(publish_voice(dir.path(), stage, names.map(str::to_string).to_vec()).is_err());
            for (i, name) in names.iter().enumerate() {
                let path = dir.path().join(name);
                if i == bad { std::fs::remove_dir(path).unwrap(); }
                else { assert_eq!(std::fs::read(&path).unwrap(), b"old"); std::fs::remove_file(path).unwrap(); }
            }
        }
    }

    #[test]
    fn a_trim_checks_audio_text_and_timing_and_restore_is_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let samples: Vec<_> = (0..32_000).map(|i| (i as f32 * 0.06).sin() * 0.2).collect();
        let path = d.join("A.wav");
        crate::audio::wavio::write_mono_f32(&path, &samples, 16_000).unwrap();
        let hash = super::super::ref_selection::source_hash(&path).unwrap();
        let revision = || super::super::ref_selection::source_revision(d, "A", &path, &hash).unwrap();
        let stale = revision();
        let mut measured = read_card(d, "A").unwrap();
        measured.lufs = Some(-21.0);
        write_card(d, "A", &measured).unwrap();
        assert_eq!(revision(), stale);
        let word = crate::voices::ref_pick::Word { word: "hello".into(), start: 0.1, end: 0.4 };
        write_words(d, "A", &[word]).unwrap();
        let trim = |end, rev: &str| apply_ref(d, "A", 0., end, Some(&hash), Some(rev), None);
        assert!(trim(1., &stale).is_err());
        let stale = revision();
        std::fs::write(d.join("A.wav.txt"), "Full original").unwrap();
        assert!(trim(1., &stale).is_err());
        assert!(trim(3., &revision()).is_err());
        assert!(trim(0.0001, &revision()).is_err());
        assert!(apply_ref(d, "A", 0., 1., None, None, Some("other")).is_err());
        assert!(original_path(d, "A").is_none());
        trim(1., &revision()).unwrap();
        assert_eq!(read_transcript(d, "A").as_deref(), Some("hello"));
        let trimmed = std::fs::read(&path).unwrap();
        let card = d.join("A.json");
        std::fs::write(&card, "{").unwrap();
        assert!(restore_original(d, "A").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), trimmed);
        assert!(original_path(d, "A").is_some());
        std::fs::remove_file(card).unwrap();
        restore_original(d, "A").unwrap();
        assert_eq!(read_transcript(d, "A").as_deref(), Some("Full original"));
        assert_eq!(super::super::ref_selection::source_hash(&path).unwrap(), hash);
        assert!(original_path(d, "A").is_none());
        edit_transcript(d, "A", "").unwrap();
        assert!(read_transcript(d, "A").is_none());
    }

    #[test]
    fn transcription_respects_manual_edits_and_merges_favorites() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        voice(d, "A", "wav");
        let first = TranscriptSource::snapshot(d, "A").unwrap();
        write_transcript(d, "A", "manual").unwrap();
        assert!(first.validate(d, "A").is_err());
        assert!(first.commit(d, "A", Some("late"), &[]).is_err());
        let second = TranscriptSource::snapshot(d, "A").unwrap();
        std::fs::write(d.join("A.wav"), b"changed").unwrap();
        assert!(second.commit(d, "A", Some("late"), &[]).is_err());
        assert_eq!(read_transcript(d, "A").as_deref(), Some("manual"));
        let last = TranscriptSource::snapshot(d, "A").unwrap();
        let mut card = read_card(d, "A").unwrap();
        card.favorite = true;
        write_card(d, "A", &card).unwrap();
        last.commit(d, "A", Some("fresh"), &[]).unwrap();
        assert!(read_card(d, "A").unwrap().favorite);
    }

    fn voice(dir: &Path, name: &str, ext: &str) {
        std::fs::write(dir.join(format!("{name}.{ext}")), b"RIFF").unwrap();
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

    #[test]
    fn stale_cleanup_never_backs_up_or_replaces_another_recording() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Actor.wav");
        let samples: Vec<_> = (0..48_000).map(|i| 0.25 * (i as f32 * 0.1).sin()).collect();
        crate::audio::wavio::write_mono_f32(&path, &samples, 24_000).unwrap();
        let before = std::fs::read(&path).unwrap();
        let result = replace_with_cleaned(dir.path(), "Actor", &path, "obsolete");
        assert_eq!(result.unwrap_err(), t!("voice-ref-source-changed"));
        assert_eq!(std::fs::read(path).unwrap(), before);
        assert!(original_path(dir.path(), "Actor").is_none());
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
