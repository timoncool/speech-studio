//! Файл проекта для переноса `.speechproj` (zip): `manifest.json` (формат, версия, нужные движки и модели, ассеты с
//! SHA-256), `project.json`, `voices.zip` — голоса, на которые ссылается проект, и по желанию `audio/` — дубли.
//! Импорт сверяет формат, движки и хэши и отказывает с названием причины; занятые имена голосов переименовываются,
//! ссылки проекта следуют за ними.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufReader, Read, Seek, Write};
use crate::voices::checked_zip::{CheckedZip, digest_hex};

use serde::{Deserialize, Serialize};
use serde::de::{DeserializeSeed, Error as _, IgnoredAny, MapAccess, SeqAccess, Visitor};
use sha2::{Digest, Sha256};

use crate::speech::jobs::SpeechPaths;
use crate::speech::project as sp;
use crate::speech::project::SpeechProject;

pub const FORMAT: &str = "speechproj";
pub const VERSION: u32 = 3;

mod media;
mod performance;
pub(super) mod personal;
mod portable;
pub(super) mod sharing;
#[cfg(test)]
mod sharing_tests;
mod stage;

#[cfg(test)]
mod boundary_tests;
#[cfg(test)]
mod performance_tests;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct EngineNeed {
    pub id: String,
    /// Движок с моделью и квантом (`qwen3-tts:Q4_K_M`), как его пишет дубль; пусто в файлах до версий.
    #[serde(default)]
    pub version: String,
}

/// Движки проекта, его персонажей и блоков и его дублей с версиями, каждый один раз.
fn engines_of(project: &SpeechProject, current: String) -> Vec<EngineNeed> {
    let mut seen: Vec<EngineNeed> = vec![EngineNeed { id: project.settings.engine.clone(), version: current }];
    let mut versions = BTreeSet::from([(seen[0].id.clone(), seen[0].version.clone())]);
    let mut ids = BTreeSet::from([project.settings.engine.clone()]);
    for t in project.blocks().flat_map(|b| b.takes.iter()).filter(|t| !t.engine.is_empty()) {
        let need = EngineNeed { id: t.engine.split(':').next().unwrap_or_default().to_string(), version: t.engine.clone() };
        if versions.insert((need.id.clone(), need.version.clone())) {
            ids.insert(need.id.clone());
            seen.push(need);
        }
    }
    for b in project.blocks() {
        let own = project.engine_of(b);
        if !ids.contains(own) {
            ids.insert(own.to_owned());
            seen.push(EngineNeed { id: own.to_string(), version: String::new() });
        }
        for side in b.ab.iter().flat_map(|vote| &vote.sides) {
            if !side.engine.is_empty() && !ids.contains(&side.engine) {
                ids.insert(side.engine.clone());
                seen.push(EngineNeed { id: side.engine.clone(), version: String::new() });
            }
        }
    }
    seen
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Asset {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    pub app_version: String,
    pub created: u64,
    pub name: String,
    pub engines: Vec<EngineNeed>,
    pub with_audio: bool,
    pub voices: Vec<String>,
    pub assets: Vec<Asset>,
    #[serde(default)]
    portable: portable::Evidence,
}

fn sha(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    digest_hex(h)
}

// Check strings before serde_json can grow its scratch buffer. The structural
// budget also covers compact lists of defaulted project objects and unknown
// JSON fields. These limits apply to the two documents, never to recordings.
struct Document<'a> {
    file: &'a mut dyn Write,
    bytes: usize,
    containers: usize,
    separators: usize,
    string_limit: usize,
    string: Option<usize>,
    escaped: bool,
}

impl<'a> Document<'a> {
    fn new(file: &'a mut dyn Write, manifest: bool) -> Self {
        Self {
            file,
            bytes: if manifest { 32 << 20 } else { 256 << 20 },
            containers: if manifest { 250_000 } else { 500_000 },
            separators: if manifest { 1_000_000 } else { 6_000_000 },
            string_limit: if manifest { 16 << 10 } else { 16 << 20 },
            string: None, escaped: false,
        }
    }
}

impl Write for Document<'_> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let limit = || std::io::Error::new(std::io::ErrorKind::InvalidData,
            t!("speechproj-bad-manifest", detail = "JSON metadata too large".to_owned()));
        self.bytes = self.bytes.checked_sub(data.len()).ok_or_else(limit)?;
        for &byte in data {
            if let Some(len) = self.string {
                if !self.escaped && byte == b'"' {
                    self.string = None;
                    continue;
                }
                if len == self.string_limit {
                    return Err(limit());
                }
                self.string = Some(len + 1);
                self.escaped = !self.escaped && byte == b'\\';
            } else {
                match byte {
                    b'"' => self.string = Some(0),
                    b'{' | b'[' => self.containers = self.containers.checked_sub(1).ok_or_else(limit)?,
                    b',' => self.separators = self.separators.checked_sub(1).ok_or_else(limit)?,
                    _ => {}
                }
            }
        }
        self.file.write_all(data)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

struct Unique<T, F> {
    key: F,
    limit: usize,
    element: std::marker::PhantomData<T>,
}

fn unique<T, K: Ord, F: Fn(&T) -> Option<K>>(limit: usize, key: F) -> Unique<T, F> {
    Unique { key, limit, element: std::marker::PhantomData }
}

impl<'de, T: Deserialize<'de>, K: Ord, F: Fn(&T) -> Option<K>> Visitor<'de> for Unique<T, F> {
    type Value = Vec<T>;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unique manifest entries")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
        let mut values = Vec::new();
        let mut seen = BTreeSet::new();
        while let Some(item) = seq.next_element::<T>()? {
            if !(self.key)(&item).is_some_and(|key| seen.insert(key)) || values.len() >= self.limit {
                return Err(A::Error::custom("invalid or duplicate manifest entry"));
            }
            values.push(item);
        }
        Ok(values)
    }
}

impl<'de, T: Deserialize<'de>, K: Ord, F: Fn(&T) -> Option<K>> DeserializeSeed<'de> for Unique<T, F> {
    type Value = Vec<T>;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Vec<T>, D::Error> {
        d.deserialize_seq(self)
    }
}

const MAX_IDENTITIES: usize = 65_536;
struct ImportManifest<'a>(&'a BTreeSet<String>, &'a std::cell::Cell<Option<String>>);

impl<'de> Visitor<'de> for ImportManifest<'_> {
    type Value = Manifest;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a speech project manifest")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Manifest, A::Error> {
        let (mut format, mut version, mut app_version, mut created, mut name) = (None, None, None, None, None);
        let (mut engines, mut with_audio, mut voices, mut assets, mut portable) = (None, None, None, None, None);
        while let Some(field) = map.next_key::<String>()? {
            match field.as_str() {
                "format" if format.is_none() => format = Some(map.next_value()?),
                "version" if version.is_none() => version = Some(map.next_value()?),
                "app_version" if app_version.is_none() => app_version = Some(map.next_value()?),
                "created" if created.is_none() => created = Some(map.next_value()?),
                "name" if name.is_none() => name = Some(map.next_value()?),
                "with_audio" if with_audio.is_none() => with_audio = Some(map.next_value()?),
                "portable" if portable.is_none() => portable = Some(map.next_value()?),
                "assets" if assets.is_none() => {
                    assets = Some(map.next_value_seed(unique(self.0.len().saturating_sub(1), |a: &Asset| {
                        if !self.0.contains(&a.path) {
                            self.1.set(Some(a.path.clone()));
                            return None;
                        }
                        (a.path != "manifest.json").then(|| a.path.clone())
                    }))?);
                }
                "voices" if voices.is_none() => {
                    let limit = if self.0.contains("voices.zip") { MAX_IDENTITIES } else { 0 };
                    voices = Some(map.next_value_seed(unique(limit, |v: &String| {
                        if limit == 0 {
                            self.1.set(Some("voices.zip".to_owned()));
                            return None;
                        }
                        (v.encode_utf16().count() <= 255).then(|| v.clone())
                    }))?);
                }
                "engines" if engines.is_none() => {
                    engines = Some(map.next_value_seed(unique(MAX_IDENTITIES, |e: &EngineNeed| {
                        Some((e.id.clone(), e.version.clone()))
                    }))?);
                }
                "format" | "version" | "app_version" | "created" | "name" | "with_audio" | "portable"
                | "assets" | "voices" | "engines" => return Err(A::Error::custom("duplicate manifest field")),
                _ => { map.next_value::<IgnoredAny>()?; }
            }
        }
        let missing = || A::Error::custom("incomplete manifest");
        Ok(Manifest {
            format: format.ok_or_else(missing)?, version: version.ok_or_else(missing)?,
            app_version: app_version.ok_or_else(missing)?, created: created.ok_or_else(missing)?,
            name: name.ok_or_else(missing)?, engines: engines.ok_or_else(missing)?,
            with_audio: with_audio.ok_or_else(missing)?, voices: voices.ok_or_else(missing)?,
            assets: assets.ok_or_else(missing)?, portable: portable.unwrap_or_default(),
        })
    }
}

/// Библиотечные ссылки экспортируемой копии, включая историю дублей.
pub fn voices_of(project: &SpeechProject) -> Vec<String> {
    let mut set = BTreeSet::new();
    portable::visit(&mut project.clone(), |name| { set.insert(name.clone()); });
    set.into_iter().collect()
}

/// Собрать `.speechproj` проекта в его папку экспорта; ответ — имя файла и размер.
pub fn pack(p: &SpeechPaths, pid: &str, with_audio: bool) -> Result<(String, u64), String> {
    pack_reviewed(p, pid, with_audio, None)
}

pub(super) fn pack_reviewed(
    p: &SpeechPaths, pid: &str, with_audio: bool, review: Option<(u64, &BTreeSet<String>)>,
) -> Result<(String, u64), String> {
    let project = match review {
        Some((revision, _)) => super::storage::with_writer(&p.workspace, pid, revision, |book| Ok(book.clone()))?,
        None => crate::speech::load(&p.workspace, pid)?,
    };
    export_project(p, pid, project, with_audio, Export::Backup(review))
}

// A file name (even an agent-generated one) is not evidence about its current bytes.
static AGENT_PACKAGES: std::sync::Mutex<BTreeSet<[u8; 32]>> = std::sync::Mutex::new(BTreeSet::new());

pub(super) fn agent_package(file: &mut std::fs::File) -> std::io::Result<bool> {
    let key = package_digest(file)?;
    Ok(AGENT_PACKAGES.lock().map_err(|_| std::io::Error::other("package registry unavailable"))?.contains(&key))
}

fn package_digest(file: &mut std::fs::File) -> std::io::Result<[u8; 32]> {
    let mut digest = Sha256::new();
    let mut buffer = [0; 16384];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(digest.finalize().into())
}

pub(super) fn pack_for_agent(p: &SpeechPaths, pid: &str) -> Result<(String, u64), String> {
    let project = crate::speech::load(&p.workspace, pid)?.agent_package_copy()?;
    // Neither take labels nor a request for audio prove the origin of the recording.
    pack_project(p, pid, project, false, true)
}

fn validate_pending(project: &SpeechProject, with_audio: bool, declared: &BTreeMap<&str, &Asset>) -> Result<(), String> {
    for block in project.blocks() {
        if block.match_previous.is_some() && with_audio {
            if let Some(take) = block.takes.iter().find(|t| Some(t.n) == block.active) {
                if let (Some(expected), Ok(previous)) = (&take.matched_audio, super::jobs::alignment::match_previous(project, block)) {
                    let path = format!("audio/{}", previous.take.file);
                    if declared.get(path.as_str()).is_none_or(|asset| &asset.sha256 != expected) {
                        return Err(t!("speechproj-asset-damaged", path = path));
                    }
                }
            }
        }
        let approval = block.approved_take.or_else(|| sp::approved_number(block));
        for take in &block.takes {
            let Some(digest) = &take.pending_recording else { continue };
            let path = format!("audio/{}", take.file);
            if take.source != "own" || approval == Some(take.n) || !with_audio
                || declared.get(path.as_str()).is_none_or(|asset| &asset.sha256 != digest) {
                return Err(t!("speechproj-asset-damaged", path = path));
            }
        }
    }
    Ok(())
}

fn pack_project(p: &SpeechPaths, pid: &str, project: SpeechProject, with_audio: bool, agent: bool) -> Result<(String, u64), String> {
    export_project(p, pid, project, with_audio, if agent { Export::Agent } else { Export::Backup(None) })
}

enum Export<'a> {
    Agent,
    Backup(Option<(u64, &'a BTreeSet<String>)>),
    Sharing(u64),
}

fn export_project(
    p: &SpeechPaths, pid: &str, mut project: SpeechProject, with_audio: bool, mode: Export<'_>,
) -> Result<(String, u64), String> {
    let agent = matches!(mode, Export::Agent);
    let sharing = matches!(mode, Export::Sharing(_));
    let (revision, selected) = match mode {
        Export::Sharing(rev) => (Some(rev), None),
        Export::Backup(Some((rev, ids))) => (Some(rev), Some(ids)),
        _ => (None, None),
    };
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    performance::export(&p.workspace.join(pid), &mut project, with_audio, selected, &mut files)?;
    if !with_audio { omit_audio(&mut project); }
    if sharing {
        sharing::redact(&mut project, with_audio);
        sharing::check_paths(&project)?;
    }
    if project.version != SpeechProject::default().version {
        return Err(t!("speechproj-not-a-package"));
    }
    portable::validate_references(&project)?;
    super::validate(&project)?;
    let resources = media::resources(&project, with_audio, VERSION)?;
    let (voices, generations) = if sharing {
        (Vec::new(), Vec::new())
    } else {
        portable::library_names(p, &project)?
    };
    let mut readers = Vec::new();
    for voice in &generations {
        readers.extend(voice.publication(&p.voices_dir)?);
    }
    if agent && (with_audio || !voices.is_empty() || !voices_of(&project).is_empty() || !resources.is_empty()) {
        return Err("unverified resources in agent package".into());
    }
    if !voices.is_empty() {
        let nested = crate::voices::http::export_zip(&p.voices_dir, &voices)?;
        files.push(("voices.zip".into(), nested));
    }
    for (path, local) in resources {
        files.push((path, media::read(&p.workspace.join(pid), &local)?));
    }
    performance::target_observations(&mut project, &files)?;
    let mut json = Vec::new();
    serde_json::to_writer_pretty(Document::new(&mut json, false), &project).map_err(|e| e.to_string())?;
    files.push(("project.json".into(), json));
    let assets: Vec<_> = files.iter().map(|(path, b)| Asset { path: path.clone(), size: b.len() as u64, sha256: sha(b) }).collect();
    validate_pending(&project, with_audio, &assets.iter().map(|a| (a.path.as_str(), a)).collect())?;
    let manifest = Manifest {
        format: FORMAT.into(),
        version: VERSION,
        app_version: crate::app::service::app_version().into(),
        created: sp::now(),
        name: project.name.clone(),
        engines: engines_of(&project, crate::speech::jobs::engine_tag(p, &project, &project.settings.engine)),
        with_audio,
        portable: if sharing { portable::Evidence::default() } else { portable::evidence(p, &project, &voices, &assets)? },
        voices,
        assets,
    };
    for voice in &generations {
        voice.verify(&p.voices_dir)?;
    }
    drop(readers);
    if manifest.engines.len() > MAX_IDENTITIES || manifest.voices.len() > MAX_IDENTITIES
        || manifest.voices.iter().any(|name| name.encode_utf16().count() > 255) {
        return Err(t!("speechproj-not-a-package"));
    }
    let mut metadata = Vec::new();
    serde_json::to_writer_pretty(Document::new(&mut metadata, true), &manifest).map_err(|e| e.to_string())?;
    let dir = p.workspace.join(pid).join("exports");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut tmp = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
    {
        let mut zip = zip::ZipWriter::new(tmp.as_file_mut());
        let deflate = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("manifest.json", deflate).map_err(|e| e.to_string())?;
        zip.write_all(&metadata).map_err(|e| e.to_string())?;
        for (path, bytes) in &files {
            let opts = if path.starts_with("audio/") || path.ends_with(".zip") { stored } else { deflate };
            zip.start_file(path.as_str(), opts.large_file(bytes.len() >= u32::MAX as usize)).map_err(|e| e.to_string())?;
            #[cfg(test)]
            crate::voices::checked_zip::failpoint("project-export-write")?;
            zip.write_all(bytes).map_err(|e| e.to_string())?;
        }
        zip.finish().map_err(|e| e.to_string())?;
    }
    drop(files);
    let length = tmp.stream_position().map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    let mut check = tmp.reopen().map_err(|e| e.to_string())?;
    if check.metadata().map_err(|e| e.to_string())?.len() != length {
        return Err(t!("speechproj-not-a-package"));
    }
    {
        let root = crate::voices::checked_zip::private_stage(None)?;
        let clean = SpeechPaths {
            workspace: root.path().join("workspace"),
            voices_dir: root.path().join("voices"),
            ..p.clone()
        };
        stage::prepare_import(&clean, &mut check)?;
    }
    if agent {
        let name = format!("agent-{}.speechproj", sp::new_id());
        check.rewind().map_err(|e| e.to_string())?;
        let key = package_digest(&mut check).map_err(|e| e.to_string())?;
        if check.stream_position().map_err(|e| e.to_string())? != length {
            return Err(t!("speechproj-not-a-package"));
        }
        drop(check);
        let mut approved = AGENT_PACKAGES.lock().map_err(|_| "package registry unavailable")?;
        tmp.persist_noclobber(dir.join(&name)).map_err(|e| e.to_string())?;
        approved.insert(key);
        return Ok((name, length));
    }
    drop(check);
    let name = format!("{}.speechproj", crate::speech::jobs::file_stem(&project.name, None));
    let publish = || tmp.persist(dir.join(&name)).map_err(|e| format!("{name}: {e}"));
    if let Some(revision) = revision {
        super::storage::with_writer(&p.workspace, pid, revision, |_| publish())?;
    } else {
        publish()?;
    }
    Ok((name, length))
}

fn omit_audio(project: &mut SpeechProject) {
    for b in project.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
        b.takes.clear();
        b.active = None;
        b.pinned = None;
        b.approved_take = None;
        b.approved_take_inferred = false;
        if b.review == "approved" {
            b.review.clear();
        }
        b.ab.clear();
        b.error = None;
    }
}

/// Разобрать `.speechproj` в новый проект; ответ — его id и голоса, добавленные в библиотеку.
pub fn unpack(p: &SpeechPaths, bytes: &[u8]) -> Result<(String, Vec<String>), String> {
    unpack_reader(p, std::io::Cursor::new(bytes))
}

pub fn unpack_reader<R: Read + Seek>(p: &SpeechPaths, reader: R) -> Result<(String, Vec<String>), String> {
    unpack_reviewed(p, reader, None)
}

pub(super) fn unpack_reviewed<R: Read + Seek>(
    p: &SpeechPaths, mut reader: R, review: Option<(&str, &BTreeSet<String>)>,
) -> Result<(String, Vec<String>), String> {
    let prepared = if let Some((expected, ids)) = review {
        // Parse exactly the bytes reviewed, even if the original reader changes between seeks.
        let mut snapshot = tempfile::tempfile().map_err(|e| e.to_string())?;
        reader.rewind().map_err(|e| e.to_string())?;
        let mut digest = Sha256::new();
        let mut buffer = [0; 16384];
        loop {
            let n = reader.read(&mut buffer).map_err(|e| e.to_string())?;
            if n == 0 { break; }
            digest.update(&buffer[..n]);
            snapshot.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
        }
        if digest_hex(digest) != expected {
            return Err(performance::conflict());
        }
        stage::prepare_reviewed(p, snapshot, Some(ids))?
    } else {
        let archive = CheckedZip::package(&mut reader)?;
        if archive.names().contains("personal.json") {
            return personal::import(p, archive);
        }
        drop(archive);
        stage::prepare_import(p, reader)?
    };
    stage::publish_prepared(p, prepared)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn paths(root: &std::path::Path) -> SpeechPaths {
        SpeechPaths {
            repo_root: root.to_path_buf(),
            workspace: root.join("workspace"),
            voices_dir: root.join("voices"),
            models_root: root.join("models"),
        }
    }

    #[test]
    fn agent_dictionary_keeps_the_rule_without_the_authors_note() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut book = sp::from_text("Book", "Public prose.", "Reader");
        book.dictionary.push(crate::text::pron_dict::Entry {
            id: "rule".into(), find: "Public".into(), say: "public".into(),
            note: "hidden-comment".into(), ..Default::default()
        });
        crate::speech::save(&p.workspace, "rules", &book).unwrap();
        let (name, _) = pack_for_agent(&p, "rules").unwrap();
        let bytes = std::fs::read(p.workspace.join("rules/exports").join(name)).unwrap();
        let (pid, _) = unpack(&p, &bytes).unwrap();
        let restored = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_eq!(restored.dictionary[0].find, "Public");
        assert_eq!(restored.dictionary[0].say, "public");
        assert!(restored.dictionary[0].note.is_empty());
        assert_eq!(crate::speech::load(&p.workspace, "rules").unwrap().dictionary[0].note, "hidden-comment");
    }

    #[test]
    fn agent_archive_has_no_recordings_or_dependent_voice_files() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let dir = p.workspace.join("book");
        for folder in [&p.voices_dir, &dir.join("refs"), &dir.join("takes")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        for name in ["closed-parent", "closed-variant"] {
            std::fs::write(p.voices_dir.join(format!("{name}.wav")), b"closed-audio").unwrap();
            std::fs::write(p.voices_dir.join(format!("{name}.words.json")),
                br#"[{"word":"closed-words","start":0,"end":1}]"#).unwrap();
        }
        crate::voices::write_card(&p.voices_dir, "closed-variant", &crate::voices::VoiceCard {
            variant_of:"closed-parent".into(), variant:"closed-style".into(), ..Default::default()
        }).unwrap();
        let mut book = sp::from_text("Book", "Public prose.", "Reader");
        book.settings.lang_voices.insert("en".into(), "closed-variant".into());
        book.settings.cloud_values.insert("legacy_json".into(), serde_json::json!({"ipa":"closed-ipa","session":"closed-token"}));
        let block = &mut book.chapters[0].blocks[0];
        block.direction = "closed-direction".into();
        block.note = "closed-note".into();
        block.own_ref = Some(sp::OwnRef { file:"closed-ref.wav".into(), text:"closed-words".into(), whole:true });
        block.active = Some(1);
        block.takes.push(sp::Take { n:1, file:"closed-take.wav".into(), source:"own".into(), ..Default::default() });
        for path in ["refs/closed-ref.wav", "takes/closed-take.wav"] {
            std::fs::write(dir.join(path), b"closed-bytes").unwrap();
        }
        crate::speech::save(&p.workspace, "book", &book).unwrap();
        let (local, _) = pack(&p, "book", true).unwrap();
        let local = dir.join("exports").join(local);
        let original = std::fs::read(&local).unwrap();
        assert!(!agent_package(&mut std::fs::File::open(&local).unwrap()).unwrap());
        let (name, _) = pack_for_agent(&p, "book").unwrap();
        let path = dir.join("exports").join(name);
        assert!(agent_package(&mut std::fs::File::open(&path).unwrap()).unwrap());
        let bytes = std::fs::read(path).unwrap();
        assert!(!bytes.windows(7).any(|w| w == b"closed-"));
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
        assert_eq!(zip.len(), 2);
        for name in ["manifest.json", "project.json"] {
            let mut data = String::new();
            zip.by_name(name).unwrap().read_to_string(&mut data).unwrap();
            assert!(!data.contains("closed-"));
            if name == "manifest.json" {
                let manifest: Manifest = serde_json::from_str(&data).unwrap();
                assert!(!manifest.with_audio && manifest.voices.is_empty());
                assert_eq!(manifest.assets.len(), 1);
            }
        }
        let (id, added) = unpack(&p, &bytes).unwrap();
        assert!(added.is_empty());
        assert_eq!(crate::speech::load(&p.workspace, &id).unwrap().blocks().next().unwrap().text, "Public prose.");
        assert_eq!(std::fs::read(local).unwrap(), original);
        assert_eq!(crate::speech::load(&p.workspace, "book").unwrap(), book);
        book.version += 1;
        assert!(book.agent_package_copy().is_err());
    }

    #[test]
    fn a_package_comes_back_as_a_new_project_and_a_damaged_one_is_refused() {
        let a = tempfile::tempdir().unwrap();
        let pa = paths(a.path());
        std::fs::create_dir_all(&pa.voices_dir).unwrap();
        crate::audio::wavio::write_mono_f32(&pa.voices_dir.join("Anna.wav"), &[0.1; 2400], 24_000).unwrap();
        let mut project = sp::from_text("Тест", "Привет.\n\nПока.", "Рассказчик");
        project.settings.voice = Some("Anna".into());
        crate::speech::save(&pa.workspace, "p1", &project).unwrap();
        let (file, _) = pack(&pa, "p1", false).unwrap();
        let bytes = std::fs::read(pa.workspace.join("p1").join("exports").join(&file)).unwrap();

        let b = tempfile::tempdir().unwrap();
        let pb = paths(b.path());
        std::fs::create_dir_all(&pb.voices_dir).unwrap();
        crate::audio::wavio::write_mono_f32(&pb.voices_dir.join("Anna.wav"), &[0.5; 2400], 24_000).unwrap();
        let (pid, added) = unpack(&pb, &bytes).unwrap();
        let back = crate::speech::load(&pb.workspace, &pid).unwrap();
        assert_eq!(back.blocks().count(), 2);
        assert_eq!(added, vec!["Anna 2".to_string()]);
        assert_eq!(back.settings.voice.as_deref(), Some("Anna 2"));

        let mut broken = bytes.clone();
        let at = broken.windows(5).position(|w| w == b"\xd0\x9f\xd1\x80\xd0").unwrap_or(broken.len() / 2);
        broken[at] ^= 0xff;
        assert!(unpack(&pb, &broken).is_err());
        assert!(unpack(&pb, b"not a zip").is_err());
    }

    #[test]
    fn the_manifest_names_each_engine_with_its_version_once() {
        let mut project = sp::from_text("Тест", "Привет.\n\nПока.", "Рассказчик");
        project.settings.engine = "qwen3-tts".into();
        let tags = ["higgs:q8_0", "qwen3-tts:Q4_K_M"];
        for (b, tag) in project.chapters[0].blocks.iter_mut().zip(tags) {
            b.takes.push(sp::Take { n: 1, engine: tag.into(), ..Default::default() });
            b.takes.push(sp::Take { n: 2, engine: tag.into(), ..Default::default() });
        }
        let need = engines_of(&project, "qwen3-tts:Q4_K_M".into());
        let got: Vec<(&str, &str)> = need.iter().map(|e| (e.id.as_str(), e.version.as_str())).collect();
        assert_eq!(got, vec![("qwen3-tts", "qwen3-tts:Q4_K_M"), ("higgs", "higgs:q8_0")]);
    }
}
