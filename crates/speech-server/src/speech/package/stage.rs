use super::*;
use crate::speech::jobs;
use crate::voices;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PreparedResource {
    pub(super) archive: String,
    pub(super) relative: String,
    pub(super) size: u64,
}

#[derive(Clone, Debug, serde::Deserialize)]
struct ProofMatch {
    block: String,
    take: u32,
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
struct Proof {
    #[serde(default)]
    matches: Vec<ProofMatch>,
    #[serde(default)]
    failures: Option<BTreeMap<String, String>>,
}

impl Proof {
    fn has_evidence(&self) -> bool {
        !self.matches.is_empty() || self.failures.as_ref().is_some_and(|f| !f.is_empty())
    }
}

pub(super) struct PreparedImport {
    pub(super) pid: String,
    pub(super) names: BTreeMap<String, String>,
    pub(super) added: Vec<(String, String)>,
    pub(super) same: Vec<String>,
    pub(super) reused: BTreeMap<String, String>,
    pub(super) resources: Vec<PreparedResource>,
    project_stage: tempfile::TempDir,
    project_root: std::path::PathBuf,
    project: SpeechProject,
    voices: Option<voices::http::PreparedVoiceArchive>,
    proof: Proof,
    before: Vec<Option<(usize, u32)>>,
}

fn proof(evidence: &super::portable::Evidence) -> Result<Proof, String> {
    let value = serde_json::to_value(evidence).map_err(|e| e.to_string())?;
    serde_json::from_value(value).map_err(|e| e.to_string())
}

fn continuation_sources(project: &SpeechProject, has_evidence: bool) -> Vec<Option<(usize, u32)>> {
    if !project.settings.continuation || !has_evidence {
        return Vec::new();
    }
    let ordinals: std::collections::HashMap<_, _> = project.blocks().enumerate()
        .map(|(i, b)| (std::ptr::from_ref(b), i)).collect();
    let sources = sp::continuation_index(project);
    project.blocks().map(|b| sources.get(b.id.as_str()).map(|&(source, take)| {
        (ordinals[&std::ptr::from_ref(source)], take.n)
    })).collect()
}

fn modern_keys(p: &SpeechPaths, project: &SpeechProject) -> Result<BTreeMap<String, String>, String> {
    let mut probe = project.clone();
    for b in probe.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
        for t in &mut b.takes {
            t.key.clear();
        }
    }
    voices::checked_voice_reads(|| jobs::keys_checked(p, &probe))
}

fn finish_project_keys(
    p: &SpeechPaths, project: &mut SpeechProject, proof: &Proof,
    before: &[Option<(usize, u32)>],
) -> Result<(), String> {
    let failures = proof.failures.clone().unwrap_or_default();
    if proof.matches.is_empty() && failures.is_empty() {
        return Ok(());
    }
    let after = continuation_sources(project, true);
    let keys = modern_keys(p, project)?;
    let matched: BTreeSet<_> = proof.matches.iter().map(|m| (m.block.as_str(), m.take)).collect();
    for (i, b) in project.chapters.iter_mut().flat_map(|c| &mut c.blocks).enumerate() {
        if before.get(i) == after.get(i) {
            for take in &mut b.takes {
                if matched.contains(&(b.id.as_str(), take.n)) {
                    take.key.clone_from(&keys[&b.id]);
                }
            }
        }
    }
    if !failures.is_empty() {
        let selected = voices::checked_voice_reads(|| jobs::keys_checked(p, project))?;
        for (i, b) in project.chapters.iter_mut().flat_map(|c| &mut c.blocks).enumerate() {
            if failures.contains_key(&b.id) && before.get(i) == after.get(i) {
                if let Some(error) = &mut b.error {
                    error.key.clone_from(&selected[&b.id]);
                }
            }
        }
    }
    Ok(())
}

fn write_private_project(stage: &Path, pid: &str, project: &SpeechProject) -> Result<(), String> {
    super::super::validate(project)?;
    let root = stage.join(pid);
    if !project.dictionary.is_empty() {
        let bytes = serde_json::to_vec(&project.dictionary).map_err(|e| e.to_string())?;
        crate::platform::fs::write_atomic(&root.join("dictionary.json"), &bytes)?;
    }
    let mut thin = project.clone();
    thin.dictionary.clear();
    let text = serde_json::to_string_pretty(&thin).map_err(|e| e.to_string())?;
    #[cfg(test)]
    crate::voices::checked_zip::failpoint("project-last-file")?;
    crate::platform::fs::write_atomic(&root.join("project.json"), text.as_bytes())?;
    let file = root.join("project.json");
    let text = fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
    if value.get("kind").and_then(serde_json::Value::as_str) != Some(crate::speech::KIND) {
        return Err(format!("project {pid} is not a speech project"));
    }
    let mut reopened: SpeechProject = serde_json::from_value(value).map_err(|e| format!("{}: {e}", file.display()))?;
    crate::speech::attach_dictionary(stage, pid, &mut reopened)?;
    super::super::validate(&reopened)?;
    Ok(())
}

fn stage_resources(
    resources: BTreeMap<String, String>, root: &Path,
) -> Result<Vec<PreparedResource>, String> {
    let mut staged = Vec::with_capacity(resources.len());
    for (archive, relative) in resources {
        let file = root.join(&relative);
        let size = fs::metadata(&file).map_err(|e| format!("{}: {e}", file.display()))?.len();
        staged.push(PreparedResource { archive, relative, size });
    }
    Ok(staged)
}

pub(super) fn prepare_import<R: Read + Seek>(
    p: &SpeechPaths, reader: R,
) -> Result<PreparedImport, String> {
    let mut archive = CheckedZip::package(reader)?;
    if !archive.names().contains("manifest.json") {
        return Err(t!("speechproj-not-a-package"));
    }
    let mut metadata = tempfile::tempfile().map_err(|e| e.to_string())?;
    archive.copy("manifest.json", Document::new(&mut metadata, true), None)?;
    metadata.rewind().map_err(|e| e.to_string())?;
    let mut decoder = serde_json::Deserializer::from_reader(BufReader::new(metadata));
    let missing = std::cell::Cell::new(None);
    let manifest = serde::Deserializer::deserialize_map(&mut decoder, ImportManifest(archive.names(), &missing))
        .and_then(|manifest| decoder.end().map(|_| manifest))
        .map_err(|e| match missing.take() {
            Some(path) => t!("speechproj-asset-missing", path = path),
            None => t!("speechproj-bad-manifest", detail = e.to_string()),
        })?;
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
    let declared: BTreeMap<_, _> = manifest.assets.iter().map(|a| (a.path.as_str(), a)).collect();
    let asset = declared.get("project.json").ok_or_else(|| t!("speechproj-asset-missing", path = "project.json".to_string()))?;
    let mut json = tempfile::tempfile().map_err(|e| e.to_string())?;
    archive.copy("project.json", Document::new(&mut json, false), Some((asset.size, &asset.sha256)))?;
    json.rewind().map_err(|e| e.to_string())?;
    let mut project: SpeechProject = serde_json::from_reader(BufReader::new(json))
        .map_err(|e| t!("speechproj-bad-manifest", detail = e.to_string()))?;
    if project.version > SpeechProject::default().version {
        return Err(t!("speechproj-too-new", version = project.version as i64, app = manifest.app_version.clone()));
    }
    if project.version == 0 {
        return Err(t!("speechproj-not-a-package"));
    }
    let check_engine = |id: &str| -> Result<(), String> {
        if crate::engines::get(id).is_none() {
            return Err(t!("speechproj-engine-missing", engine = id.to_owned()));
        }
        Ok(())
    };
    check_engine(&project.settings.engine)?;
    portable::validate_references(&project)?;
    super::super::validate(&project)?;
    for block in project.blocks() {
        check_engine(project.engine_of(block))?;
        for take in block.takes.iter().filter(|t| !t.engine.is_empty()) {
            check_engine(take.engine.split(':').next().unwrap_or_default())?;
        }
        for side in block.ab.iter().flat_map(|vote| &vote.sides).filter(|s| !s.engine.is_empty()) {
            check_engine(&side.engine)?;
        }
    }
    validate_pending(&project, manifest.with_audio, &declared)?;
    let resources = media::resources(&project, manifest.with_audio, manifest.version)?;
    let mut expected: BTreeSet<&str> = resources.keys().map(String::as_str).collect();
    expected.insert("project.json");
    if !manifest.voices.is_empty() {
        expected.insert("voices.zip");
    }
    if let Some(path) = expected.iter().find(|path| !declared.contains_key(**path)) {
        return Err(t!("speechproj-asset-missing", path = (*path).to_owned()));
    }
    for path in archive.names() {
        if path != "manifest.json" && !expected.contains(path.as_str()) {
            return Err(t!("speechproj-bad-path", path = path.clone()));
        }
    }
    let mut zip = if let Some(asset) = declared.get("voices.zip") {
        let mut file = tempfile::tempfile().map_err(|e| e.to_string())?;
        archive.copy("voices.zip", &mut file, Some((asset.size, &asset.sha256)))?;
        Some(file)
    } else {
        None
    };
    let verified = portable::verify(p, &project, &manifest, zip.as_mut())?;
    let proof = proof(&verified)?;
    let before = continuation_sources(&project, proof.has_evidence());

    fs::create_dir_all(&p.workspace).map_err(|e| format!("{}: {e}", p.workspace.display()))?;
    let project_stage = crate::voices::checked_zip::private_stage(Some(&p.workspace))?;
    let pid = sp::new_id();
    if p.workspace.join(&pid).try_exists().map_err(|e| e.to_string())? {
        return Err(format!("project {pid} already exists"));
    }
    let project_root = project_stage.path().join(&pid);
    fs::create_dir(&project_root).map_err(|e| format!("{}: {e}", project_root.display()))?;

    let prepared_voices = if let Some(mut file) = zip {
        file.rewind().map_err(|e| e.to_string())?;
        Some(voices::http::prepare_voice_archive(&p.voices_dir, &mut file)?)
    } else {
        None
    };
    let mut names = BTreeMap::new();
    let mut added = Vec::new();
    let mut same = Vec::new();
    let mut reused = BTreeMap::new();
    if let Some(voices) = &prepared_voices {
        names = voices.names.clone();
        added = voices.added.clone();
        same = voices.same.clone();
        reused = voices.reused.clone();
        let mut targets: BTreeMap<String, String> = added.iter().cloned().collect();
        for source in &same {
            targets.insert(source.clone(), voices::sanitize(source));
        }
        portable::visit(&mut project, |name| {
            if let Some(target) = targets.get(name) {
                name.clone_from(target);
            }
        });
    }

    media::prepare(&project_root, &resources, &mut archive, &declared)?;
    let resources = stage_resources(resources, &project_root)?;
    write_private_project(project_stage.path(), &pid, &project)?;

    Ok(PreparedImport {
        pid, names, added, same, reused, resources, project_stage, project_root, project, voices: prepared_voices,
        proof, before,
    })
}

fn remove_if_present(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn remove_empty_dir(path: &Path) -> Result<(), String> {
    match fs::remove_dir(path) {
        Ok(()) => Ok(()),
        // Foreign data in the new root is never ours to remove.
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty) => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn cleanup_owned_root(root: &Path, resources: &[PreparedResource]) -> Result<(), String> {
    let mut failed = None;
    for name in ["project.json", "dictionary.json", ".project.rev", "project.json.tmp", "dictionary.json.tmp"] {
        if let Err(error) = remove_if_present(&root.join(name)) {
            failed.get_or_insert(error);
        }
    }
    let mut parents: BTreeSet<std::path::PathBuf> = BTreeSet::new();
    for resource in resources {
        let target = root.join(&resource.relative);
        if let Err(error) = remove_if_present(&target) {
            failed.get_or_insert(error);
        }
        if let Some(parent) = target.parent() {
            parents.insert(parent.to_owned());
        }
    }
    for parent in parents.into_iter().rev() {
        if let Err(error) = remove_empty_dir(&parent) {
            failed.get_or_insert(error);
        }
    }
    if let Err(error) = remove_empty_dir(root) {
        failed.get_or_insert(error);
    }
    failed.map_or(Ok(()), Err)
}

fn publish_project(
    p: &SpeechPaths, pid: &str, project_root: &Path, resources: &[PreparedResource],
    mut project: SpeechProject, proof: &Proof, before: &[Option<(usize, u32)>],
    added: &[(String, String)],
) -> Result<Option<fs::File>, String> {
    let installed: BTreeSet<String> = added.iter().map(|(_, target)| target.clone()).collect();
    if installed.is_empty() {
        finish_project_keys(p, &mut project, proof, before)?;
    } else {
        voices::with_pinned_references(&p.voices_dir, installed, || {
            finish_project_keys(p, &mut project, proof, before)
        })?;
    }
    super::super::validate(&project)?;
    let root = p.workspace.join(pid);
    fs::create_dir(&root).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            format!("{}: project already exists: {e}", root.display())
        } else {
            format!("{}: {e}", root.display())
        }
    })?;
    let publish = || -> Result<Option<fs::File>, String> {
        for resource in resources {
            let source = project_root.join(&resource.relative);
            let target = root.join(&resource.relative);
            let size = fs::metadata(&source).map_err(|e| format!("{}: {e}", source.display()))?.len();
            if size != resource.size {
                return Err(format!("{}: staged resource changed", source.display()));
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            fs::rename(&source, &target).map_err(|e| format!("{}: {e}", target.display()))?;
        }
        let gate = (!added.is_empty()).then(|| voices::project_publication(&p.voices_dir)).transpose()?;
        if gate.is_some() {
            super::super::validate(&project)?;
            let mut thin = project.clone();
            thin.dictionary.clear();
            let file = tempfile::NamedTempFile::new_in(&p.workspace).map_err(|e| e.to_string())?;
            serde_json::to_writer_pretty(file.as_file(), &thin).map_err(|e| e.to_string())?;
            file.as_file().sync_all().map_err(|e| e.to_string())?;
            super::super::storage::with_project_lock(&p.workspace, pid, || {
                crate::app::save_with_revision(&root, || {
                    if !project.dictionary.is_empty() {
                        let bytes = serde_json::to_vec(&project.dictionary).map_err(|e| e.to_string())?;
                        crate::platform::fs::write_atomic(&root.join("dictionary.json"), &bytes)?;
                    }
                    voices::publish_document(&p.voices_dir, file, &root.join("project.json"))
                })
            })?;
        } else {
            crate::speech::save(&p.workspace, pid, &project)?;
        }
        Ok(gate)
    };
    match publish() {
        Ok(gate) => Ok(gate),
        Err(error) => {
            match cleanup_owned_root(&root, resources) {
                Ok(()) => Err(error),
                Err(rollback) => Err(format!("{error}; rollback: {rollback}")),
            }
        }
    }
}

#[allow(dead_code)]
pub(super) fn publish_coordinated(
    p: &SpeechPaths, prepared: PreparedImport,
) -> Result<(String, Vec<String>), String> {
    let PreparedImport {
        pid, project_stage, project_root, resources, mut project, voices, proof, before, added, ..
    } = prepared;
    for resource in &resources {
        let file = project_root.join(&resource.relative);
        let info = fs::symlink_metadata(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        if !info.is_file() || info.len() != resource.size {
            return Err(format!("{}: staged resource changed", file.display()));
        }
    }
    let names = added.into_iter().map(|(_, name)| name).collect::<Vec<_>>();
    let stage = project_stage.path().to_owned();
    super::super::archive_import::coordinate(p, &pid, project_stage, voices, |private| {
        finish_project_keys(private, &mut project, &proof, &before)?;
        write_private_project(&stage, &pid, &project)
    })?;
    Ok((pid, names))
}

pub(super) fn publish_prepared(
    p: &SpeechPaths, prepared: PreparedImport,
) -> Result<(String, Vec<String>), String> {
    let PreparedImport {
        pid, resources, project_stage, project_root, project, voices, proof, before, ..
    } = prepared;
    if let Some(voices) = voices {
        let project_pid = pid.clone();
        let (added, gate) = voices::http::commit_voice_archive(&p.voices_dir, voices, move |added, _same| {
            let gate = publish_project(
                p, &project_pid, &project_root, &resources, project, &proof, &before, &added
            )?;
            let names = added.into_iter().map(|(_, target)| target).collect::<Vec<_>>();
            Ok((names, gate))
        })?;
        drop(project_stage);
        drop(gate);
        if !added.is_empty() {
            crate::app::publish(serde_json::json!({"changed":"voices"}));
        }
        Ok((pid, added))
    } else {
        let gate = publish_project(
            p, &pid, &project_root, &resources, project, &proof, &before, &[]
        )?;
        drop(project_stage);
        drop(gate);
        Ok((pid, Vec::new()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{pack, unpack};
    use super::super::tests::paths;
    use crate::speech::project as sp;
    use std::io::{Cursor, Write};

    fn package(
        project: &SpeechProject,
        voices: &[(&str, &[u8], Option<&str>, Option<voices::VoiceCard>)],
        resources: &[(&str, &[u8])],
        with_audio: bool,
    ) -> Vec<u8> {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        fs::create_dir_all(&p.voices_dir).unwrap();
        for (name, audio, text, card) in voices {
            fs::write(p.voices_dir.join(format!("{name}.wav")), audio).unwrap();
            if let Some(text) = text {
                fs::write(p.voices_dir.join(format!("{name}.txt")), text).unwrap();
            }
            if let Some(card) = card {
                voices::write_card(&p.voices_dir, name, card).unwrap();
            }
        }
        let dir = p.workspace.join("book");
        for (relative, bytes) in resources {
            let file = dir.join(relative);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, bytes).unwrap();
        }
        crate::speech::save(&p.workspace, "book", project).unwrap();
        let (name, _) = pack(&p, "book", with_audio).unwrap();
        fs::read(dir.join("exports").join(name)).unwrap()
    }

    fn invalid_dictionary_package(project: &SpeechProject) -> Vec<u8> {
        let json = serde_json::to_vec(project).unwrap();
        let manifest = serde_json::json!({
            "format": FORMAT, "version": VERSION, "app_version": "1", "created": 1, "name": project.name,
            "engines": [], "with_audio": false, "voices": [],
            "assets": [{"path": "project.json", "size": json.len(), "sha256": sha(&json)}]
        });
        let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
        out.start_file("manifest.json", zip::write::SimpleFileOptions::default()).unwrap();
        serde_json::to_writer(&mut out, &manifest).unwrap();
        out.start_file("project.json", zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(&json).unwrap();
        out.finish().unwrap().into_inner()
    }

    fn private_stages(root: &Path) -> Vec<std::path::PathBuf> {
        fs::read_dir(root).unwrap().filter_map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            (name.starts_with(".speech-import-") && name != ".speech-import-keep").then(|| entry.path())
        }).collect()
    }

    fn keep_stage(root: &Path) {
        fs::create_dir_all(root.join(".speech-import-keep")).unwrap();
        fs::write(root.join(".speech-import-keep/keep"), b"keep").unwrap();
    }

    #[tokio::test]
    async fn real_prepare_publishes_nothing_until_commit_and_cancel_removes_only_its_stage() {
        let root = tempfile::tempdir().unwrap();
        let dst = paths(root.path());
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.voice = Some("Anna".into());
        let card = voices::VoiceCard { gender: "female".into(), ..Default::default() };
        let bytes = package(
            &project,
            &[("Anna", b"shared-audio", Some("spoken"), Some(card))],
            &[],
            false,
        );
        fs::create_dir_all(&dst.workspace).unwrap();
        keep_stage(&dst.workspace);
        keep_stage(&dst.voices_dir);

        let prepared = prepare_import(&dst, Cursor::new(bytes.clone())).unwrap();
        assert_eq!(prepared.names.get("Anna").map(String::as_str), Some("Anna"));
        assert_eq!(prepared.added, [("Anna".into(), "Anna".into())]);
        assert!(prepared.same.is_empty());
        assert!(prepared.project_stage.path().parent() == Some(dst.workspace.as_path()));
        assert_eq!(private_stages(&dst.voices_dir).len(), 1);
        assert!(!dst.workspace.join(&prepared.pid).exists());
        assert!(!dst.voices_dir.join("Anna.wav").exists());
        assert!(!dst.voices_dir.join("Anna.json").exists());

        let state = crate::AppState::new(root.path());
        let response = crate::speech::http::list(
            axum::extract::State(state), axum::extract::Query(Vec::<(String, String)>::new()),
        ).await;
        assert!(response.status().is_success());
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let listed: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(listed["projects"], serde_json::json!([]));
        let (voices, broken) = voices::list(&dst.voices_dir);
        assert!(voices.is_empty() && broken.is_empty());

        let pid = prepared.pid.clone();
        drop(prepared);
        assert!(!dst.workspace.join(&pid).exists());
        assert!(private_stages(&dst.workspace).is_empty());
        assert!(private_stages(&dst.voices_dir).is_empty());
        assert_eq!(fs::read(dst.workspace.join(".speech-import-keep/keep")).unwrap(), b"keep");
        assert_eq!(fs::read(dst.voices_dir.join(".speech-import-keep/keep")).unwrap(), b"keep");

        let prepared = prepare_import(&dst, Cursor::new(bytes)).unwrap();
        let (published, added) = publish_prepared(&dst, prepared).unwrap();
        assert_eq!(added, ["Anna"]);
        assert!(dst.workspace.join(&published).join("project.json").is_file());
        assert!(dst.voices_dir.join("Anna.wav").is_file());
        assert_eq!(voices::get(&dst.voices_dir, "Anna").unwrap().card.gender, "female");
        assert!(private_stages(&dst.workspace).is_empty());
        assert!(private_stages(&dst.voices_dir).is_empty());
        assert_eq!(fs::read(dst.workspace.join(".speech-import-keep/keep")).unwrap(), b"keep");
        assert_eq!(fs::read(dst.voices_dir.join(".speech-import-keep/keep")).unwrap(), b"keep");
    }

    #[test]
    fn public_unpack_keeps_its_added_names_and_reopens_with_a_fresh_revision() {
        let root = tempfile::tempdir().unwrap();
        let dst = paths(root.path());
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.voice = Some("Anna".into());
        let bytes = package(
            &project,
            &[("Anna", b"shared-audio", Some("spoken"), None)],
            &[],
            false,
        );
        let (pid, added) = unpack(&dst, &bytes).unwrap();
        assert_eq!(added, ["Anna"]);
        assert_eq!(crate::speech::load(&dst.workspace, &pid).unwrap().settings.voice.as_deref(), Some("Anna"));
        assert!(dst.voices_dir.join("Anna.wav").is_file());
        assert_eq!(crate::app::revision(&pid), 1);
    }

    #[test]
    fn prepare_reuses_an_identical_voice_but_splits_one_with_changed_text() {
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.voice = Some("Anna".into());
        let bytes = package(
            &project,
            &[("Anna", b"shared-audio", Some("spoken"), None)],
            &[],
            false,
        );
        let same_root = tempfile::tempdir().unwrap();
        let same = paths(same_root.path());
        fs::create_dir_all(&same.voices_dir).unwrap();
        fs::write(same.voices_dir.join("Anna.wav"), b"shared-audio").unwrap();
        fs::write(same.voices_dir.join("Anna.txt"), b"spoken").unwrap();
        let first = prepare_import(&same, Cursor::new(bytes.clone())).unwrap();
        assert!(first.added.is_empty());
        assert_eq!(first.same, ["Anna"]);
        assert_eq!(first.reused.get("Anna").map(|revision| revision.len()), Some(64));
        assert_eq!(first.project.settings.voice.as_deref(), Some("Anna"));
        let (_, added) = publish_prepared(&same, first).unwrap();
        assert!(added.is_empty());
        assert_eq!(fs::read(same.voices_dir.join("Anna.wav")).unwrap(), b"shared-audio");
        assert_eq!(fs::read(same.voices_dir.join("Anna.txt")).unwrap(), b"spoken");

        let changed_root = tempfile::tempdir().unwrap();
        let changed = paths(changed_root.path());
        fs::create_dir_all(&changed.voices_dir).unwrap();
        fs::write(changed.voices_dir.join("Anna.wav"), b"shared-audio").unwrap();
        fs::write(changed.voices_dir.join("Anna.txt"), b"changed").unwrap();
        let prepared = prepare_import(&changed, Cursor::new(bytes)).unwrap();
        assert_eq!(prepared.added, [("Anna".into(), "Anna 2".into())]);
        assert!(prepared.same.is_empty() && prepared.reused.is_empty());
        assert_eq!(prepared.project.settings.voice.as_deref(), Some("Anna 2"));
        assert!(!changed.voices_dir.join("Anna 2.wav").exists());
        let (id, added) = publish_prepared(&changed, prepared).unwrap();
        assert_eq!(added, ["Anna 2"]);
        assert_eq!(fs::read(changed.voices_dir.join("Anna.wav")).unwrap(), b"shared-audio");
        assert_eq!(fs::read(changed.voices_dir.join("Anna.txt")).unwrap(), b"changed");
        assert_eq!(fs::read(changed.voices_dir.join("Anna 2.wav")).unwrap(), b"shared-audio");
        assert_eq!(crate::speech::load(&changed.workspace, &id).unwrap().settings.voice.as_deref(), Some("Anna 2"));
    }

    #[test]
    fn prepare_refuses_an_ambiguous_target_before_any_publication() {
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.voice = Some("Anna".into());
        let bytes = package(
            &project,
            &[("Anna", b"shared-audio", Some("spoken"), None)],
            &[],
            false,
        );
        let root = tempfile::tempdir().unwrap();
        let dst = paths(root.path());
        fs::create_dir_all(&dst.voices_dir).unwrap();
        fs::write(dst.voices_dir.join("Anna.wav"), b"shared-audio").unwrap();
        fs::write(dst.voices_dir.join("Anna.txt"), b"spoken").unwrap();
        fs::write(dst.voices_dir.join("Anna.words.wav"), b"other-audio").unwrap();
        let error = prepare_import(&dst, Cursor::new(bytes)).err().unwrap();
        assert!(error.contains("ambiguous voice sidecar"), "{error}");
        assert!(!dst.voices_dir.join("Anna 2.wav").exists());
        assert!(private_stages(&dst.workspace).is_empty());
        assert!(private_stages(&dst.voices_dir).is_empty());
    }

    #[test]
    fn one_mapping_renames_a_variant_parent_and_never_cascades_or_touches_existing_projects() {
        let mut project = sp::from_lines("Book", "One.\nTwo.\nThree.", "Reader");
        project.settings.voice = Some("A".into());
        project.chapters[0].blocks[1].voice = Some("A 2".into());
        project.settings.lang_voices.insert("en".into(), "Child".into());
        let variant = voices::VoiceCard {
            variant_of: "Parent".into(), variant: "soft".into(), ..Default::default()
        };
        let bytes = package(
            &project,
            &[
                ("A", b"source-a", None, None),
                ("A 2", b"source-a2", None, None),
                ("Parent", b"source-parent", None, None),
                ("Child", b"source-child", None, Some(variant)),
            ],
            &[],
            false,
        );
        let root = tempfile::tempdir().unwrap();
        let dst = paths(root.path());
        fs::create_dir_all(&dst.voices_dir).unwrap();
        for (name, audio) in [("A", &b"local-a"[..]), ("Parent", &b"local-parent"[..])] {
            fs::write(dst.voices_dir.join(format!("{name}.wav")), audio).unwrap();
        }
        let existing = sp::from_text("Existing", "Keep.", "Reader");
        crate::speech::save(&dst.workspace, "existing", &existing).unwrap();
        let existing_bytes = fs::read(dst.workspace.join("existing/project.json")).unwrap();

        let prepared = prepare_import(&dst, Cursor::new(bytes)).unwrap();
        assert_eq!(prepared.names.get("A").map(String::as_str), Some("A 3"));
        assert_eq!(prepared.names.get("A 2").map(String::as_str), Some("A 2"));
        assert_eq!(prepared.names.get("Parent").map(String::as_str), Some("Parent 2"));
        assert_eq!(prepared.names.get("Child").map(String::as_str), Some("Child"));
        assert_eq!(prepared.project.settings.voice.as_deref(), Some("A 3"));
        assert_eq!(prepared.project.chapters[0].blocks[1].voice.as_deref(), Some("A 2"));
        let voice_stage = private_stages(&dst.voices_dir).into_iter().next().unwrap();
        let child: voices::VoiceCard = serde_json::from_slice(
            &fs::read(voice_stage.join("install/Child.json")).unwrap(),
        ).unwrap();
        assert_eq!(child.variant_of, "Parent 2");
        for (name, audio) in [("A", &b"local-a"[..]), ("Parent", &b"local-parent"[..])] {
            assert_eq!(fs::read(dst.voices_dir.join(format!("{name}.wav"))).unwrap(), audio);
        }
        assert_eq!(fs::read(dst.workspace.join("existing/project.json")).unwrap(), existing_bytes);

        let (id, added) = publish_prepared(&dst, prepared).unwrap();
        assert_eq!(added, ["A 3", "A 2", "Child", "Parent 2"]);
        for (name, audio) in [("A", &b"local-a"[..]), ("Parent", &b"local-parent"[..])] {
            assert_eq!(fs::read(dst.voices_dir.join(format!("{name}.wav"))).unwrap(), audio);
        }
        assert_eq!(fs::read(dst.voices_dir.join("A 3.wav")).unwrap(), b"source-a");
        assert_eq!(fs::read(dst.voices_dir.join("A 2.wav")).unwrap(), b"source-a2");
        assert_eq!(voices::get(&dst.voices_dir, "Child").unwrap().card.variant_of, "Parent 2");
        let loaded = crate::speech::load(&dst.workspace, &id).unwrap();
        assert_eq!(loaded.settings.voice.as_deref(), Some("A 3"));
        assert_eq!(loaded.chapters[0].blocks[1].voice.as_deref(), Some("A 2"));
        assert_eq!(loaded.settings.lang_voices["en"], "Child");
        assert_eq!(fs::read(dst.workspace.join("existing/project.json")).unwrap(), existing_bytes);
        assert_eq!(crate::speech::load(&dst.workspace, "existing").unwrap(), existing);
    }

    #[test]
    fn prepare_rejects_a_broken_dictionary_before_creating_stages() {
        let mut project = sp::from_text("Broken", "Hello.", "Reader");
        let entry = || crate::text::pron_dict::Entry {
            id: "same".into(), find: "a".into(), say: "b".into(), ..Default::default()
        };
        project.dictionary = vec![entry(), entry()];
        let root = tempfile::tempdir().unwrap();
        let dst = paths(root.path());
        let error = prepare_import(&dst, Cursor::new(invalid_dictionary_package(&project))).err().unwrap();
        assert_eq!(error, t!("dict-bad-id", id = "same".to_owned()));
        assert!(!dst.workspace.exists());
        assert!(!dst.voices_dir.exists());
    }

    #[test]
    fn prepare_materializes_refs_media_cover_and_selected_and_inactive_takes_on_two_roots() {
        let mut project = sp::from_text("Book", "First.\n\nSecond.", "Narrator");
        project.settings.voice = Some("Narrator".into());
        project.book = Some(sp::BookMeta { cover: Some("cover.png".into()), ..Default::default() });
        let block = &mut project.chapters[0].blocks[0];
        let id = block.id.clone();
        let text = block.text.clone();
        block.own_ref = Some(sp::OwnRef {
            file: "personal.wav".into(), text: "reference text".into(), whole: true,
        });
        block.active = Some(1);
        for (n, file) in [(1, "one.wav"), (2, "two.wav")] {
            block.takes.push(sp::Take {
                n, file: file.into(), duration: 1.0, source: "own".into(), text: text.clone(),
                ..Default::default()
            });
        }
        project.tracks.push(sp::Track {
            id: "rain".into(),
            clips: vec![sp::TrackClip {
                id, file: "rain.mp3".into(), duration: 2.0, ..Default::default()
            }],
            ..Default::default()
        });
        let bytes = package(
            &project,
            &[("Narrator", b"narrator-audio", None, None)],
            &[
                ("refs/personal.wav", b"personal"),
                ("takes/one.wav", b"take-one"),
                ("takes/two.wav", b"take-two"),
                ("media/rain.mp3", b"rain"),
                ("cover.png", b"cover"),
            ],
            true,
        );
        let workspace_root = tempfile::tempdir().unwrap();
        let voices_root = tempfile::tempdir().unwrap();
        let dst = SpeechPaths {
            repo_root: workspace_root.path().to_owned(),
            workspace: workspace_root.path().join("workspace"),
            voices_dir: voices_root.path().join("voices"),
            models_root: workspace_root.path().join("models"),
        };
        let prepared = prepare_import(&dst, Cursor::new(bytes)).unwrap();
        let relatives: BTreeSet<_> = prepared.resources.iter().map(|r| r.relative.as_str()).collect();
        assert_eq!(relatives, BTreeSet::from([
            "cover.png", "media/rain.mp3", "refs/personal.wav", "takes/one.wav", "takes/two.wav",
        ]));
        assert!(prepared.resources.iter().any(|r| r.archive == "cover/cover.png"));
        for resource in &prepared.resources {
            assert!(prepared.project_root.join(&resource.relative).is_file());
            assert_eq!(prepared.project_root.join(&resource.relative).metadata().unwrap().len(), resource.size);
        }
        assert!(prepared.project_stage.path().starts_with(&dst.workspace));
        assert_eq!(private_stages(&dst.workspace).len(), 1);
        assert_eq!(private_stages(&dst.voices_dir).len(), 1);
        assert!(!dst.workspace.join(&prepared.pid).exists());
        assert!(!dst.voices_dir.join("Narrator.wav").exists());

        let (id, added) = publish_prepared(&dst, prepared).unwrap();
        assert_eq!(added, ["Narrator"]);
        let loaded = crate::speech::load(&dst.workspace, &id).unwrap();
        let block = loaded.blocks().next().unwrap();
        assert_eq!(block.active, Some(1));
        assert_eq!(block.takes.iter().map(|t| t.n).collect::<Vec<_>>(), [1, 2]);
        assert!(block.review.is_empty() && block.approved_take.is_none());
        assert_eq!(block.own_ref.as_ref().map(|r| r.file.as_str()), Some("personal.wav"));
        assert_eq!(loaded.tracks[0].clips[0].file, "rain.mp3");
        assert_eq!(loaded.book.as_ref().and_then(|b| b.cover.as_deref()), Some("cover.png"));
        for (relative, expected) in [
            ("refs/personal.wav", &b"personal"[..]),
            ("takes/one.wav", &b"take-one"[..]),
            ("takes/two.wav", &b"take-two"[..]),
            ("media/rain.mp3", &b"rain"[..]),
            ("cover.png", &b"cover"[..]),
        ] {
            assert_eq!(fs::read(dst.workspace.join(&id).join(relative)).unwrap(), expected);
        }
    }

    #[test]
    fn prepare_failure_on_the_last_write_of_each_volume_leaves_only_foreign_stages() {
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.voice = Some("Anna".into());
        project.book = Some(sp::BookMeta { cover: Some("cover.png".into()), ..Default::default() });
        let bytes = package(
            &project,
            &[("Anna", b"shared-audio", Some("spoken"), None)],
            &[("cover.png", b"cover")],
            false,
        );
        for point in ["voice-last-file", "project-last-file"] {
            let root = tempfile::tempdir().unwrap();
            let dst = paths(root.path());
            fs::create_dir_all(&dst.workspace).unwrap();
            keep_stage(&dst.workspace);
            keep_stage(&dst.voices_dir);
            crate::voices::checked_zip::inject_failure(point);
            let error = prepare_import(&dst, Cursor::new(bytes.clone())).err().unwrap();
            assert!(error.contains(point), "{error}");
            assert!(private_stages(&dst.workspace).is_empty());
            assert!(private_stages(&dst.voices_dir).is_empty());
            assert_eq!(fs::read(dst.workspace.join(".speech-import-keep/keep")).unwrap(), b"keep");
            assert_eq!(fs::read(dst.voices_dir.join(".speech-import-keep/keep")).unwrap(), b"keep");
            assert!(!dst.voices_dir.join("Anna.wav").exists());
            assert!(fs::read_dir(&dst.workspace).unwrap().all(|entry| {
                let name = entry.unwrap().file_name();
                name == ".speech-import-keep"
            }));
        }
    }

    #[test]
    fn publish_rechecks_an_occupied_target_name_and_keeps_the_foreign_voice() {
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.voice = Some("Anna".into());
        let bytes = package(
            &project,
            &[("Anna", b"shared-audio", Some("spoken"), None)],
            &[],
            false,
        );
        let root = tempfile::tempdir().unwrap();
        let dst = paths(root.path());
        let prepared = prepare_import(&dst, Cursor::new(bytes)).unwrap();
        fs::create_dir_all(&dst.voices_dir).unwrap();
        fs::write(dst.voices_dir.join("Anna.wav"), b"intruder").unwrap();
        let error = publish_prepared(&dst, prepared).err().unwrap();
        assert_eq!(error, "voice_source_changed");
        assert_eq!(fs::read(dst.voices_dir.join("Anna.wav")).unwrap(), b"intruder");
        assert!(!dst.voices_dir.join("Anna.txt").exists());
        assert!(private_stages(&dst.workspace).is_empty());
        assert!(private_stages(&dst.voices_dir).is_empty());
        assert!(fs::read_dir(&dst.workspace).unwrap().all(|entry| {
            !sp::is_pid(&entry.unwrap().file_name().to_string_lossy())
        }));
    }

    #[test]
    fn occupied_project_target_rolls_back_only_the_added_voice_and_keeps_foreign_files() {
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.voice = Some("Anna".into());
        let bytes = package(
            &project,
            &[("Anna", b"shared-audio", Some("spoken"), None)],
            &[],
            false,
        );
        let root = tempfile::tempdir().unwrap();
        let dst = paths(root.path());
        let prepared = prepare_import(&dst, Cursor::new(bytes)).unwrap();
        let root_dir = dst.workspace.join(&prepared.pid);
        fs::create_dir_all(&root_dir).unwrap();
        fs::write(root_dir.join("keep.txt"), b"keep").unwrap();
        let error = publish_prepared(&dst, prepared).err().unwrap();
        assert!(error.contains("project already exists"), "{error}");
        assert_eq!(fs::read(root_dir.join("keep.txt")).unwrap(), b"keep");
        assert!(!root_dir.join("project.json").exists());
        assert!(!dst.voices_dir.join("Anna.wav").exists());
        assert!(!dst.voices_dir.join("Anna.txt").exists());
        assert!(private_stages(&dst.workspace).is_empty());
        assert!(private_stages(&dst.voices_dir).is_empty());
    }
}
