//! Файл проекта для переноса `.speechproj` (zip): `manifest.json` (формат, версия, нужные движки и модели, ассеты с
//! SHA-256), `project.json`, `voices.zip` — голоса, на которые ссылается проект, и по желанию `audio/` — дубли.
//! Импорт сверяет формат, движки и хэши и отказывает с названием причины; занятые имена голосов переименовываются,
//! ссылки проекта следуют за ними.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::speech::jobs::SpeechPaths;
use crate::speech::project as sp;
use crate::speech::project::SpeechProject;

pub const FORMAT: &str = "speechproj";
pub const VERSION: u32 = 3;

mod media;
mod portable;

#[cfg(test)]
mod boundary_tests;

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
    for t in project.blocks().flat_map(|b| b.takes.iter()).filter(|t| !t.engine.is_empty()) {
        let need = EngineNeed { id: t.engine.split(':').next().unwrap_or_default().to_string(), version: t.engine.clone() };
        if !seen.contains(&need) {
            seen.push(need);
        }
    }
    for b in project.blocks() {
        let own = project.engine_of(b);
        if !seen.iter().any(|e| e.id == own) {
            seen.push(EngineNeed { id: own.to_string(), version: String::new() });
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
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Библиотечные ссылки экспортируемой копии, включая историю дублей.
pub fn voices_of(project: &SpeechProject) -> Vec<String> {
    let mut set = BTreeSet::new();
    portable::visit(&mut project.clone(), |name| { set.insert(name.clone()); });
    set.into_iter().collect()
}

/// Собрать `.speechproj` проекта в его папку экспорта; ответ — имя файла и размер.
pub fn pack(p: &SpeechPaths, pid: &str, with_audio: bool) -> Result<(String, u64), String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    pack_project(p, pid, project, with_audio, false)
}

// A file name (even an agent-generated one) is not evidence about its current bytes.
static AGENT_PACKAGES: std::sync::Mutex<BTreeSet<[u8; 32]>> = std::sync::Mutex::new(BTreeSet::new());

pub(super) fn agent_package(file: &mut std::fs::File) -> std::io::Result<bool> {
    let mut digest = Sha256::new();
    let mut buffer = [0; 16384];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    let key: [u8; 32] = digest.finalize().into();
    Ok(AGENT_PACKAGES.lock().map_err(|_| std::io::Error::other("package registry unavailable"))?.contains(&key))
}

pub(super) fn pack_for_agent(p: &SpeechPaths, pid: &str) -> Result<(String, u64), String> {
    let project = crate::speech::load(&p.workspace, pid)?.agent_package_copy()?;
    // Neither take labels nor a request for audio prove the origin of the recording.
    pack_project(p, pid, project, false, true)
}

fn pack_project(p: &SpeechPaths, pid: &str, mut project: SpeechProject, with_audio: bool, agent: bool) -> Result<(String, u64), String> {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    if !with_audio {
        for c in &mut project.chapters {
            for b in &mut c.blocks {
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
    }
    super::validate(&project)?;
    if agent && (!voices_of(&project).is_empty() || !media::resources(&project, with_audio, VERSION)?.is_empty()) {
        return Err("unverified resources in agent package".into());
    }
    let voices = portable::library_names(p, &project)?;
    if !voices.is_empty() {
        files.push(("voices.zip".into(), crate::voices::http::export_zip(&p.voices_dir, &voices)?));
    }
    for (path, local) in media::resources(&project, with_audio, VERSION)? {
        files.push((path, media::read(&p.workspace.join(pid), &local)?));
    }
    files.push(("project.json".into(), serde_json::to_vec_pretty(&project).map_err(|e| e.to_string())?));
    let assets: Vec<_> = files.iter().map(|(path, b)| Asset { path: path.clone(), size: b.len() as u64, sha256: sha(b) }).collect();
    let manifest = Manifest {
        format: FORMAT.into(),
        version: VERSION,
        app_version: crate::app::service::app_version().into(),
        created: sp::now(),
        name: project.name.clone(),
        engines: engines_of(&project, crate::speech::jobs::engine_tag(p, &project, &project.settings.engine)),
        with_audio,
        portable: portable::evidence(p, &project, &voices, &assets)?,
        voices,
        assets,
    };
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let deflate = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("manifest.json", deflate).map_err(|e| e.to_string())?;
        zip.write_all(&serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        for (path, bytes) in &files {
            let opts = if path.starts_with("audio/") || path.ends_with(".zip") { stored } else { deflate };
            zip.start_file(path.as_str(), opts).map_err(|e| e.to_string())?;
            zip.write_all(bytes).map_err(|e| e.to_string())?;
        }
        zip.finish().map_err(|e| e.to_string())?;
    }
    let bytes = buf.into_inner();
    let dir = p.workspace.join(pid).join("exports");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if agent {
        let name = format!("agent-{}.speechproj", sp::new_id());
        let mut tmp = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
        tmp.write_all(&bytes).map_err(|e| e.to_string())?;
        let key = Sha256::digest(&bytes).into();
        let mut approved = AGENT_PACKAGES.lock().map_err(|_| "package registry unavailable")?;
        tmp.persist_noclobber(dir.join(&name)).map_err(|e| e.to_string())?;
        approved.insert(key);
        return Ok((name, bytes.len() as u64));
    }
    let name = format!("{}.speechproj", crate::speech::jobs::file_stem(&project.name, None));
    std::fs::write(dir.join(&name), &bytes).map_err(|e| format!("{name}: {e}"))?;
    Ok((name, bytes.len() as u64))
}

/// Разобрать `.speechproj` в новый проект; ответ — его id и голоса, добавленные в библиотеку.
pub fn unpack(p: &SpeechPaths, bytes: &[u8]) -> Result<(String, Vec<String>), String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|_| t!("speechproj-not-a-package"))?;
    archive.validate_header_consistency().map_err(|e| e.to_string())?;
    let mut entries: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = f.name().map_err(|e| e.to_string())?.to_string();
        if f.is_dir() || f.is_symlink() || name.as_bytes() != f.name_raw() || entries.contains_key(&name) {
            return Err(t!("speechproj-bad-path", path = name));
        }
        let mut data = Vec::new();
        f.read_to_end(&mut data).map_err(|e| e.to_string())?;
        if data.len() as u64 != f.size() {
            return Err(t!("speechproj-asset-damaged", path = name));
        }
        entries.insert(name, data);
    }
    let manifest: Manifest = entries
        .get("manifest.json")
        .ok_or_else(|| t!("speechproj-not-a-package"))
        .and_then(|b| serde_json::from_slice(b).map_err(|e| t!("speechproj-bad-manifest", detail = e.to_string())))?;
    if manifest.format != FORMAT || manifest.version == 0 {
        return Err(t!("speechproj-not-a-package"));
    }
    if manifest.version > VERSION {
        return Err(t!("speechproj-too-new", version = manifest.version as i64, app = manifest.app_version.clone()));
    }
    for e in &manifest.engines {
        if crate::engines::get(&e.id).is_none() {
            return Err(t!("speechproj-engine-missing", engine = e.id.clone()));
        }
    }
    let mut declared = BTreeSet::new();
    for a in &manifest.assets {
        if a.path == "manifest.json" || !declared.insert(a.path.as_str()) {
            return Err(t!("speechproj-bad-path", path = a.path.clone()));
        }
        let data = entries.get(&a.path).ok_or_else(|| t!("speechproj-asset-missing", path = a.path.clone()))?;
        if data.len() as u64 != a.size || sha(data) != a.sha256 {
            return Err(t!("speechproj-asset-damaged", path = a.path.clone()));
        }
    }
    let mut project: SpeechProject = serde_json::from_slice(entries.get("project.json").ok_or_else(|| t!("speechproj-asset-missing", path = "project.json".to_string()))?)
        .map_err(|e| t!("speechproj-bad-manifest", detail = e.to_string()))?;
    super::validate(&project)?;
    let resources = media::resources(&project, manifest.with_audio, manifest.version)?;
    let mut expected: BTreeSet<&str> = resources.keys().map(String::as_str).collect();
    expected.insert("project.json");
    if !manifest.voices.is_empty() {
        expected.insert("voices.zip");
    }
    if let Some(path) = expected.difference(&declared).next() {
        return Err(t!("speechproj-asset-missing", path = (*path).to_owned()));
    }
    for path in entries.keys() {
        if path != "manifest.json" && !expected.contains(path.as_str()) {
            return Err(t!("speechproj-bad-path", path = path.clone()));
        }
    }
    let zip = entries.get("voices.zip").map(Vec::as_slice);
    let verified = portable::verify(p, &project, &manifest, zip)?;
    let pid = sp::new_id();
    let root = p.workspace.join(&pid);
    std::fs::create_dir_all(&p.workspace).map_err(|e| format!("{}: {e}", p.workspace.display()))?;
    std::fs::create_dir(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    let result = (|| {
        media::prepare(&root, &resources, &entries)?;
        let added = portable::restore(p, &mut project, zip, verified)?;
        crate::speech::save(&p.workspace, &pid, &project)?;
        Ok((pid, added))
    })();
    if let Err(error) = &result {
        std::fs::remove_dir_all(&root).map_err(|e| format!("{error}; {}: {e}", root.display()))?;
    }
    result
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
    fn agent_archive_has_no_recordings_or_dependent_voice_files() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let dir = p.workspace.join("book");
        for folder in [&p.voices_dir, &dir.join("refs"), &dir.join("takes")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        for name in ["closed-parent", "closed-variant"] {
            std::fs::write(p.voices_dir.join(format!("{name}.wav")), b"closed-audio").unwrap();
            std::fs::write(p.voices_dir.join(format!("{name}.words.json")), b"closed-words").unwrap();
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
