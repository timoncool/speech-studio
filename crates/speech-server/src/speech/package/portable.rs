use super::*;
use crate::speech::jobs;
use crate::voices;
use std::fs;
use std::time::{Duration, UNIX_EPOCH};

fn library_voice(engine: &str, name: &str) -> bool {
    !name.is_empty() && !name.contains([':', '/', '\\']) && !name.chars().any(char::is_control)
        && !crate::engines::is_cloud(engine)
        && !crate::engines::get(engine).is_some_and(|e| e.presets.iter().any(|p| p.id == name))
}

pub(super) fn validate_references(project: &SpeechProject) -> Result<(), String> {
    // Check stored values once, before voice_of expands inherited names.
    let names = project.settings.voice.iter().chain(std::iter::once(&project.settings.cloud_voice))
        .chain(project.settings.lang_voices.values())
        .chain(project.cast.values()).chain(project.blocks().flat_map(|block| {
            block.voice.iter().chain(block.takes.iter().map(|take| &take.voice))
                .chain(block.ab.iter().flat_map(|vote| &vote.sides).filter_map(|side| side.voice.as_ref()))
        }));
    for name in names {
        if name.encode_utf16().nth(255).is_some() {
            return Err(t!("voices-bad-name"));
        }
    }
    Ok(())
}

pub(super) fn visit(project: &mut SpeechProject, mut apply: impl FnMut(&mut String)) {
    let mut visit = |engine: &str, name: &mut String| {
        let id = engine.split(':').next().unwrap_or_default();
        if library_voice(id, name) {
            apply(name);
        }
    };
    let default = project.settings.engine.as_str();
    let speaker_engine = |speaker: &str| project.cast_engines.get(speaker).map(String::as_str)
        .filter(|s| !s.is_empty()).unwrap_or(default);
    if let Some(v) = &mut project.settings.voice {
        visit(default, v);
    }
    for v in project.settings.lang_voices.values_mut() {
        visit(default, v);
    }
    for (speaker, v) in &mut project.cast {
        visit(speaker_engine(speaker), v);
    }
    for b in project.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
        let engine = b.engine.as_deref().filter(|s| !s.is_empty()).unwrap_or_else(|| speaker_engine(&b.speaker));
        if let Some(v) = &mut b.voice {
            visit(engine, v);
        }
        for side in b.ab.iter_mut().flat_map(|vote| &mut vote.sides) {
            if let Some(v) = &mut side.voice {
                visit(if side.engine.is_empty() { engine } else { &side.engine }, v);
            }
        }
        for take in &mut b.takes {
            if take.source != "cloud" {
                visit(if take.engine.is_empty() { engine } else { &take.engine }, &mut take.voice);
            }
        }
    }
}

pub(super) fn library_names(p: &SpeechPaths, project: &SpeechProject) -> Result<Vec<String>, String> {
    let mut names = BTreeSet::new();
    for name in voices_of(project) {
        let Some(_audio) = voices::lookup_audio(&p.voices_dir, &name)? else {
            continue;
        };
        let path = p.voices_dir.join(format!("{name}.json"));
        if path.try_exists().map_err(|e| e.to_string())? {
            let file = fs::File::open(&path).map_err(|e| e.to_string())?;
            let card: voices::VoiceCard = serde_json::from_reader(BufReader::new(file))
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if card.kind == "preset" {
                continue;
            }
            if !card.variant_of.is_empty() {
                if !library_voice("", &card.variant_of) || voices::lookup_audio(&p.voices_dir, &card.variant_of)?.is_none() {
                    return Err(format!("{name}: missing variant parent {}", card.variant_of));
                }
                names.insert(card.variant_of);
            }
        }
        names.insert(name);
    }
    Ok(names.into_iter().collect())
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Evidence {
    // Only local replay can attest a model version. Never take it from the package.
    #[serde(skip)]
    higgs: Option<String>,
    #[serde(deserialize_with = "unique_map")]
    stamps: BTreeMap<String, Duration>,
    #[serde(deserialize_with = "match_list")]
    matches: Vec<Match>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "failure_map")]
    failures: Option<BTreeMap<String, String>>,
}

const MAX_EVIDENCE: usize = 250_000;

fn failure_map<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<BTreeMap<String, String>>, D::Error> {
    unique_map(d).map(Some)
}

fn unique_map<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<BTreeMap<String, T>, D::Error> {
    struct Entries<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Entries<T> {
        type Value = BTreeMap<String, T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("unique evidence identities")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut entries = BTreeMap::new();
            while let Some(key) = map.next_key::<String>()? {
                if entries.len() >= MAX_EVIDENCE || entries.contains_key(&key) {
                    return Err(serde::de::Error::custom("invalid or duplicate evidence identity"));
                }
                entries.insert(key, map.next_value::<T>()?);
            }
            Ok(entries)
        }
    }
    d.deserialize_map(Entries(std::marker::PhantomData))
}

fn match_list<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Match>, D::Error> {
    unique(MAX_EVIDENCE, |m: &Match| Some((m.block.clone(), m.take))).deserialize(d)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Match {
    block: String,
    take: u32,
    digest: String,
}

fn modern_keys(p: &SpeechPaths, project: &SpeechProject, higgs: &mut Option<String>) -> Result<BTreeMap<String, String>, String> {
    // Suppress only legacy selection, not active takes: they determine continuation.
    let mut probe = project.clone();
    for b in probe.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
        for t in &mut b.takes {
            t.key.clear();
        }
    }
    voices::checked_voice_reads(|| jobs::keys_with_higgs(p, &probe, higgs))
}

pub(super) fn evidence(p: &SpeechPaths, project: &SpeechProject, names: &[String], assets: &[Asset]) -> Result<Evidence, String> {
    collect_evidence(p, project, names, assets, None)
}

fn collect_evidence(p: &SpeechPaths, project: &SpeechProject, names: &[String], assets: &[Asset], claims: Option<&Evidence>) -> Result<Evidence, String> {
    validate_references(project)?;
    let requested: BTreeSet<_> = claims.iter().flat_map(|c| &c.matches).map(|m| (&m.block, m.take)).collect();
    let requested_blocks: BTreeSet<_> = requested.iter().map(|(id, _)| id.as_str()).collect();
    let mut remaining = 32usize << 20;
    let mut proof = Evidence::default();
    if !project.blocks().any(|b| !b.takes.is_empty() || b.error.is_some()) {
        return Ok(proof);
    }
    if project.blocks().filter_map(|b| project.voice_of(b)).any(|v| v.contains(['/', '\\', ':'])) {
        return Err("invalid reference name".into());
    }
    let mut higgs = None;
    let current = modern_keys(p, project, &mut higgs)?;
    let failures = proof.failures.insert(BTreeMap::new());
    let selected = voices::checked_voice_reads(|| jobs::keys_with_higgs(p, project, &mut higgs))?;
    if claims.is_some() {
        proof.higgs = higgs;
    }
    let identity = sha(&serde_json::to_vec(assets).map_err(|e| e.to_string())?);
    for b in project.blocks().filter(|b| !b.takes.is_empty() || b.error.is_some()) {
        if claims.is_some_and(|c| !requested_blocks.contains(b.id.as_str())
            && !c.failures.as_ref().is_some_and(|f| f.contains_key(&b.id))) {
            continue;
        }
        if let Some(name) = project.voice_of(b).filter(|v| library_voice(project.engine_of(b), v)) {
            if !names.contains(&name) {
                continue;
            }
            if !proof.stamps.contains_key(&name) {
                if proof.stamps.len() >= MAX_EVIDENCE {
                    return Err(t!("speechproj-not-a-package"));
                }
                let file = voices::lookup_audio(&p.voices_dir, &name)?.ok_or_else(|| format!("missing voice: {name}"))?;
                let time = fs::metadata(&file).and_then(|m| m.modified()).map_err(|e| format!("{}: {e}", file.display()))?;
                proof.stamps.insert(name, time.duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?);
            }
        }
        let check_failure = claims.is_none_or(|c| c.failures.as_ref().is_some_and(|f| f.contains_key(&b.id))
            || b.active.is_some_and(|n| requested.contains(&(&b.id, n))));
        if let Some(error) = b.error.as_ref().filter(|error| check_failure && error.key == selected[&b.id]) {
            if failures.len() >= MAX_EVIDENCE {
                return Err(t!("speechproj-not-a-package"));
            }
            let inputs = (&identity, &b.id, &error.key, &error.text, &current[&b.id]);
            failures.insert(b.id.clone(), sha(&serde_json::to_vec(&inputs).map_err(|e| e.to_string())?));
        }
        for take in &b.takes {
            if claims.is_some() && !requested.contains(&(&b.id, take.n)) {
                continue;
            }
            if take.key == current[&b.id] || (b.active == Some(take.n) && take.key == selected[&b.id]) {
                if proof.matches.len() >= MAX_EVIDENCE || b.id.len() > 16 << 10 {
                    return Err(t!("speechproj-not-a-package"));
                }
                remaining = remaining.checked_sub(b.id.len() + 64).ok_or_else(|| t!("speechproj-not-a-package"))?;
                let inputs = (&identity, &b.id, take.n, &take.key, &current[&b.id]);
                proof.matches.push(Match {
                    block: b.id.clone(), take: take.n,
                    digest: sha(&serde_json::to_vec(&inputs).map_err(|e| e.to_string())?),
                });
            }
        }
    }
    Ok(proof)
}

pub(super) fn verify(p: &SpeechPaths, project: &SpeechProject, manifest: &Manifest, zip: Option<&mut fs::File>) -> Result<Evidence, String> {
    let declared: BTreeSet<_> = manifest.voices.iter().map(String::as_str).collect();
    let blocks: BTreeMap<_, _> = project.blocks().map(|b| (b.id.as_str(), b)).collect();
    let takes: BTreeSet<_> = project.blocks().flat_map(|b| b.takes.iter().map(move |t| (b.id.as_str(), t.n))).collect();
    if manifest.portable.stamps.keys().any(|name| !declared.contains(name.as_str()))
        || manifest.portable.matches.iter().any(|m| !takes.contains(&(m.block.as_str(), m.take)))
        || manifest.portable.failures.iter().flat_map(|map| map.keys())
            .any(|id| blocks.get(id.as_str()).is_none_or(|b| b.error.is_none())) {
        return Err("undeclared portable evidence identity".into());
    }
    let replay = voices::checked_zip::private_stage(None)?;
    let source = SpeechPaths { voices_dir: replay.path().to_owned(), ..p.clone() };
    if let Some(reader) = zip {
        reader.rewind().map_err(|e| e.to_string())?;
        let mut archive = CheckedZip::package(reader)?;
        let mut names = BTreeSet::new();
        for (path, owner, ext) in archive.voice_entries()? {
            let stem = owner.as_str();
            if !declared.contains(stem) || !super::super::naming::safe_file(&path)
                || voices::check_name(stem)? != stem {
                return Err(t!("speechproj-bad-path", path = path));
            }
            if matches!(ext.as_str(), "wav" | "mp3" | "flac" | "m4a" | "ogg") && !names.insert(stem.to_owned()) {
                return Err(format!("{stem}: multiple audio files"));
            }
            let mut out = fs::File::create_new(replay.path().join(format!("{stem}.{ext}"))).map_err(|e| format!("{path}: {e}"))?;
            archive.copy_voice(&path, &mut out)?;
        }
        if names.len() != manifest.voices.len() || manifest.voices.iter().any(|v| !names.contains(v)) {
            return Err("voice archive does not match manifest".into());
        }
        if manifest.version >= 3 && names.into_iter().collect::<Vec<_>>() != library_names(&source, project)? {
            return Err("voice archive does not match project".into());
        }
    }
    if manifest.version < 3 || (manifest.portable.matches.is_empty() && manifest.portable.failures.as_ref().is_none_or(BTreeMap::is_empty)) {
        return Ok(Evidence::default());
    }
    // Replay the original tag only in isolation. The destination file keeps its own time.
    for (name, stamp) in &manifest.portable.stamps {
        let path = voices::lookup_audio(replay.path(), name)?.ok_or_else(|| format!("missing reference: {name}"))?;
        let time = UNIX_EPOCH.checked_add(*stamp).ok_or("invalid reference timestamp")?;
        fs::File::options().write(true).open(path).and_then(|f| f.set_modified(time)).map_err(|e| e.to_string())?;
    }
    let mut replayed = collect_evidence(&source, project, &manifest.voices, &manifest.assets, Some(&manifest.portable))?;
    let claimed: BTreeSet<_> = manifest.portable.matches.iter().map(|m| (&m.block, m.take, &m.digest)).collect();
    replayed.matches.retain(|m| claimed.contains(&(&m.block, m.take, &m.digest)));
    if let Some(failures) = &mut replayed.failures {
        let verified: BTreeSet<_> = replayed.matches.iter().map(|m| (&m.block, m.take)).collect();
        let current: BTreeSet<_> = project.blocks().filter_map(|b| {
            let error = b.error.as_ref()?;
            let active = b.takes.iter().find(|t| Some(t.n) == b.active)?;
            (active.key == error.key && verified.contains(&(&b.id, active.n))).then_some(b.id.as_str())
        }).collect();
        if let Some(proofs) = &manifest.portable.failures {
            // A destination dictionary can make a stale error current again.
            // Only a verified active take independently confirms the export key.
            if failures.iter().any(|(id, digest)| current.contains(id.as_str()) && proofs.get(id) != Some(digest)) {
                return Err("inconsistent project failure evidence".into());
            }
            failures.retain(|id, digest| proofs.get(id) == Some(&*digest));
        } else {
            // Early v3 only recorded take inputs. Replay must independently select
            // the error key and the matching take must be active.
            failures.retain(|id, _| current.contains(id.as_str()));
        }
    }
    Ok(replayed)
}

pub(super) fn restore(
    p: &SpeechPaths, stage: &std::path::Path, pid: &str, project: &mut SpeechProject,
    zip: Option<&mut fs::File>, verified: Evidence,
) -> Result<Vec<String>, String> {
    let importing_voices = zip.is_some();
    let before = continuation_sources(project, &verified);
    let finish = |mapped: Vec<(String, String)>, same| -> Result<(Vec<String>, Option<fs::File>), String> {
        let added = if importing_voices {
            let installed = mapped.iter().map(|(_, target)| target.clone()).collect();
            voices::with_pinned_references(&p.voices_dir, installed, || remap(p, project, verified, mapped, same, before))?
        } else {
            remap(p, project, verified, mapped, same, before)?
        };
        let media = fs::read_dir(stage).and_then(|entries| entries.collect::<std::io::Result<Vec<_>>>())
            .map_err(|e| format!("{}: {e}", stage.display()))?;
        let root = p.workspace.join(pid);
        fs::create_dir(&root).map_err(|e| format!("{}: {e}", root.display()))?;
        let publish = || -> Result<Option<fs::File>, String> {
            for entry in media {
                let target = root.join(entry.file_name());
                fs::rename(entry.path(), &target).map_err(|e| format!("{}: {e}", target.display()))?;
            }
            // Publishing a new project needs no previous dictionary backup.
            // Install it before the document, which is the visibility boundary.
            let gate = (!added.is_empty()).then(|| voices::project_publication(&p.voices_dir)).transpose()?;
            if gate.is_some() {
                super::super::validate(project)?;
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
                crate::speech::save(&p.workspace, pid, project)?;
            }
            Ok(gate)
        };
        match publish() {
            Ok(gate) => Ok((added, gate)),
            Err(error) => {
                fs::remove_dir_all(&root).map_err(|e| format!("{error}; {}: {e}", root.display()))?;
                Err(error)
            }
        }
    };
    let (added, gate) = if let Some(reader) = zip {
        reader.rewind().map_err(|e| e.to_string())?;
        voices::http::import_zip_with(&p.voices_dir, reader, finish)?
    } else {
        finish(Vec::new(), Vec::new())?
    };
    drop(gate);
    if !added.is_empty() {
        crate::app::publish(serde_json::json!({"changed":"voices"}));
    }
    Ok(added)
}

// Renaming never reorders blocks. Use source ordinals instead of copying
// (or hashing) a potentially very long source id for each successor.
fn continuation_sources(project: &SpeechProject, proof: &Evidence) -> Vec<Option<(usize, u32)>> {
    if !project.settings.continuation || (proof.matches.is_empty() && proof.failures.as_ref().is_none_or(BTreeMap::is_empty)) {
        return Vec::new();
    }
    let ordinals: std::collections::HashMap<_, _> = project.blocks().enumerate()
        .map(|(i, b)| (std::ptr::from_ref(b), i)).collect();
    let sources = sp::continuation_index(project);
    project.blocks().map(|b| sources.get(b.id.as_str()).map(|&(source, take)| {
        (ordinals[&std::ptr::from_ref(source)], take.n)
    })).collect()
}

fn remap(
    p: &SpeechPaths, project: &mut SpeechProject, verified: Evidence, mapped: Vec<(String, String)>, same: Vec<String>,
    before: Vec<Option<(usize, u32)>>,
) -> Result<Vec<String>, String> {
    let added = mapped.iter().map(|(_, to)| to.clone()).collect();
    if !mapped.is_empty() || !same.is_empty() {
        let targets: BTreeMap<_, _> = mapped.into_iter().chain(same.into_iter().map(|v| {
            let name = voices::sanitize(&v);
            (v, name)
        })).collect();
        visit(project, |v| {
            if let Some(target) = targets.get(v) {
                v.clone_from(target);
            }
        });
    }
    let after = continuation_sources(project, &verified);
    let failures = verified.failures.unwrap_or_default();
    if !verified.matches.is_empty() || !failures.is_empty() {
        let mut higgs = verified.higgs;
        let keys = modern_keys(p, project, &mut higgs)?;
        let matched: BTreeSet<_> = verified.matches.iter().map(|m| (&m.block, m.take)).collect();
        for (i, b) in project.chapters.iter_mut().flat_map(|c| &mut c.blocks).enumerate() {
            if before.get(i) == after.get(i) {
                for t in &mut b.takes {
                    if matched.contains(&(&b.id, t.n)) {
                        t.key.clone_from(&keys[&b.id]);
                    }
                }
            }
        }
        if !failures.is_empty() {
            // An unmatched active take can still select a compatible legacy key.
            let selected = voices::checked_voice_reads(|| jobs::keys_with_higgs(p, project, &mut higgs))?;
            for (i, b) in project.chapters.iter_mut().flat_map(|c| &mut c.blocks).enumerate() {
                if failures.contains_key(&b.id) && before.get(i) == after.get(i) {
                    if let Some(error) = &mut b.error {
                        error.key.clone_from(&selected[&b.id]);
                    }
                }
            }
        }
    }
    Ok(added)
}

#[cfg(test)]
impl SpeechPaths {
    pub(crate) fn assert_higgs_import(&self, directory: &std::path::Path) {
        let mut book = sp::from_lines("Book", "Hello.", "Reader");
        book.settings.engine = "higgs".into();
        book.settings.auto_stress = false;
        let id = book.chapters[0].blocks[0].id.clone();
        let key = jobs::keys_checked(self, &book).unwrap()[&id].clone();
        let block = &mut book.chapters[0].blocks[0];
        block.active = Some(1);
        block.takes.push(sp::Take { n: 1, file: "one.wav".into(), key: key.clone(), ..Default::default() });
        block.error = Some(sp::BlockError { key: key.clone(), text: "failed".into() });
        let manifest = Manifest {
            format: FORMAT.into(), version: 3, app_version: "1".into(), created: 1, name: "Book".into(),
            engines: vec![], with_audio: true, voices: vec![], assets: vec![],
            portable: evidence(self, &book, &[], &[]).unwrap(),
        };
        let verified = verify(self, &book, &manifest, None).unwrap();
        assert_eq!(verified.matches.len(), 1);
        assert!(verified.failures.as_ref().unwrap().contains_key(&id));
        let before = continuation_sources(&book, &verified);
        fs::write(directory.join("chat_template.jinja"), "b").unwrap();
        remap(self, &mut book, verified, vec![], vec![], before).unwrap();
        assert_ne!(jobs::keys_checked(self, &book).unwrap()[&id], key);
        let block = &book.chapters[0].blocks[0];
        assert_eq!(block.takes[0].key, key);
        assert_eq!(block.error.as_ref().unwrap().key, key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::paths;

    #[test]
    fn continuations_share_a_compact_source_identity() {
        let mut book = sp::from_lines("Book", "Hello.\nAgain.\nLast.", "Reader");
        book.settings.continuation = true;
        let blocks = &mut book.chapters[0].blocks;
        blocks[0].id = "x".repeat(1 << 20);
        blocks[0].active = Some(1);
        blocks[0].takes.push(sp::Take { n: 1, ..Default::default() });
        blocks[1].hidden = true;
        assert!(continuation_sources(&book, &Evidence::default()).is_empty());
        let mut proof = Evidence::default();
        proof.matches.push(Match { block: "test".into(), take: 1, digest: String::new() });
        assert_eq!(continuation_sources(&book, &proof), [None, Some((0, 1)), Some((0, 1))]);
        book.chapters[0].blocks[1].hidden = false;
        assert_eq!(continuation_sources(&book, &proof), [None, Some((0, 1)), None]);
    }

    #[test]
    fn failure_only_replay_does_not_expand_unclaimed_shared_takes() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut book = sp::from_text("Book", "Hello.", "Reader");
        let id = "x".repeat(16_385);
        book.chapters[0].blocks[0].id = id.clone();
        let key = modern_keys(&p, &book, &mut None).unwrap()[&id].clone();
        let block = &mut book.chapters[0].blocks[0];
        block.error = Some(sp::BlockError { key: key.clone(), text: "failed".into() });
        for n in 1..=128 {
            block.takes.push(sp::Take { n, file: "shared.wav".into(), key: key.clone(), ..Default::default() });
        }
        let claims = Evidence { failures: Some(BTreeMap::from([(id.clone(), String::new())])), ..Default::default() };
        let proof = collect_evidence(&p, &book, &[], &[], Some(&claims)).unwrap();
        assert!(proof.matches.is_empty());
        assert!(proof.failures.unwrap().contains_key(&id));
        assert!(evidence(&p, &book, &[], &[]).is_err());
    }

    #[test]
    fn inactive_verified_take_does_not_remap_an_unverified_failure() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut book = sp::from_text("Book", "Hello.", "Reader");
        let block = &mut book.chapters[0].blocks[0];
        block.active = Some(1);
        block.takes.push(sp::Take { n: 1, key: "legacy".into(), ..Default::default() });
        block.takes.push(sp::Take { n: 2, key: "modern".into(), ..Default::default() });
        block.error = Some(sp::BlockError { key: "modern".into(), text: "old failure".into() });
        let mut verified = Evidence::default();
        for take in [1, 2] {
            verified.matches.push(Match { block: block.id.clone(), take, digest: String::new() });
        }
        let before = continuation_sources(&book, &verified);
        remap(&p, &mut book, verified, vec![], vec![], before).unwrap();
        let b = &book.chapters[0].blocks[0];
        assert_eq!(b.error.as_ref().unwrap().key, "modern");
        assert_ne!(b.takes[1].key, "modern");
        assert_eq!(sp::status_for(&book, b, &b.takes[0].key), "ready");
    }

    #[test]
    fn failures_survive_renaming_without_a_current_take() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let q = paths(&root.path().join("target"));
        for (dir, data) in [(&p.voices_dir, "source"), (&q.voices_dir, "local")] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("Reader.wav"), data).unwrap();
        }
        let mut book = sp::from_lines("Book", "No take.\nOld take.\nOld error.", "Speaker");
        book.settings.voice = Some("Reader".into());
        let dir = p.workspace.join("book");
        fs::create_dir_all(dir.join("takes")).unwrap();
        fs::write(dir.join("takes/old.wav"), b"old").unwrap();
        let stale = &mut book.chapters[0].blocks[1];
        stale.active = Some(1);
        stale.takes.push(sp::Take { n: 1, file: "old.wav".into(), key: "old".into(), ..Default::default() });
        let keys = jobs::keys_checked(&p, &book).unwrap();
        for (index, block) in book.chapters[0].blocks.iter_mut().enumerate() {
            let key = if index == 2 { "old".into() } else { keys[&block.id].clone() };
            block.error = Some(sp::BlockError { key, text: "failed".into() });
        }
        crate::speech::save(&p.workspace, "book", &book).unwrap();
        let (name, _) = pack(&p, "book", true).unwrap();
        let (id, added) = unpack_reader(&q, fs::File::open(dir.join("exports").join(name)).unwrap()).unwrap();
        assert_eq!(added, ["Reader 2"]);
        let copy = crate::speech::load(&q.workspace, &id).unwrap();
        let keys = jobs::keys_checked(&q, &copy).unwrap();
        for (index, block) in copy.blocks().enumerate() {
            assert_eq!(sp::status_for(&copy, block, &keys[&block.id]), ["failed", "failed", "pending"][index]);
        }
        assert_eq!(copy.chapters[0].blocks[1].takes[0].key, "old");
    }

    #[test]
    fn early_v3_only_carries_current_failures_with_a_verified_active_take() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        fs::create_dir_all(&p.voices_dir).unwrap();
        fs::write(p.voices_dir.join("Anna.wav"), b"source").unwrap();
        let mut book = sp::from_lines("Book", "Current.\nStale.", "Reader");
        book.settings.voice = Some("Anna".into());
        let dir = p.workspace.join("book");
        fs::create_dir_all(dir.join("takes")).unwrap();
        fs::write(dir.join("takes/one.wav"), b"audio").unwrap();
        let keys = jobs::keys_checked(&p, &book).unwrap();
        for (i, b) in book.chapters[0].blocks.iter_mut().enumerate() {
            b.active = Some(1);
            let key = keys[&b.id].clone();
            b.takes.push(sp::Take { n: 1, file: "one.wav".into(), key: key.clone(), ..Default::default() });
            b.error = Some(sp::BlockError { key: if i == 0 { key } else { "stale".into() }, text: "failed".into() });
        }
        crate::speech::save(&p.workspace, "book", &book).unwrap();
        let (name, _) = pack(&p, "book", true).unwrap();
        let mut original = zip::ZipArchive::new(fs::File::open(dir.join("exports").join(name)).unwrap()).unwrap();
        for case in ["legacy", "empty", "mismatch", "current"] {
            let q = paths(&root.path().join(case));
            fs::create_dir_all(&q.voices_dir).unwrap();
            fs::write(q.voices_dir.join("Anna.wav"), b"local").unwrap();
            let mut out = zip::ZipWriter::new(tempfile::tempfile().unwrap());
            for index in 0..original.len() {
                let mut file = original.by_index(index).unwrap();
                let path = file.name().unwrap().into_owned();
                out.start_file(path.as_str(), zip::write::SimpleFileOptions::default()).unwrap();
                if path == "manifest.json" {
                    let mut manifest: serde_json::Value = serde_json::from_reader(file).unwrap();
                    assert_eq!(manifest["version"], 3);
                    let portable = manifest["portable"].as_object_mut().unwrap();
                    let mut proofs = portable.remove("failures").unwrap();
                    assert_eq!(proofs.as_object().unwrap().len(), 1);
                    if case != "legacy" {
                        if case == "empty" {
                            proofs = serde_json::json!({});
                        } else if case == "mismatch" {
                            proofs[book.chapters[0].blocks[0].id.as_str()] = serde_json::json!("wrong");
                        }
                        portable.insert("failures".into(), proofs);
                    }
                    serde_json::to_writer(&mut out, &manifest).unwrap();
                } else {
                    std::io::copy(&mut file, &mut out).unwrap();
                }
            }
            let result = unpack_reader(&q, out.finish().unwrap());
            if matches!(case, "empty" | "mismatch") {
                assert_eq!(result.unwrap_err(), "inconsistent project failure evidence");
                assert!(!q.workspace.exists() && !q.voices_dir.join("Anna 2.wav").exists());
                continue;
            }
            let (id, added) = result.unwrap();
            assert_eq!(added, ["Anna 2"]);
            let copy = crate::speech::load(&q.workspace, &id).unwrap();
            let keys = jobs::keys_checked(&q, &copy).unwrap();
            for (i, b) in copy.blocks().enumerate() {
                assert_eq!(sp::status_for(&copy, b, &keys[&b.id]), if i == 0 { "failed" } else { "ready" });
            }
        }
    }

    #[test]
    fn publication_does_not_replace_an_existing_project_or_its_revision() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let original = sp::from_text("Original", "Original.", "Reader");
        crate::speech::save(&p.workspace, "existing", &original).unwrap();
        let dir = p.workspace.join("existing");
        let revision = crate::app::project_revision_at(&dir).unwrap();
        let stage = tempfile::tempdir_in(&p.workspace).unwrap();
        fs::write(stage.path().join("cover.png"), b"new").unwrap();
        let mut imported = sp::from_text("Imported", "Imported.", "Reader");
        assert!(restore(&p, stage.path(), "existing", &mut imported, None, Evidence::default()).is_err());
        assert!(!dir.join("cover.png").exists());
        assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
        assert_eq!(crate::speech::load(&p.workspace, "existing").unwrap(), original);
    }

    #[test]
    fn destination_revision_error_rolls_back_media_and_voices_without_publishing() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let q = paths(&root.path().join("destination"));
        fs::create_dir_all(&p.voices_dir).unwrap();
        fs::write(p.voices_dir.join("Anna.wav"), b"source").unwrap();
        let mut book = sp::from_text("Book", "Hello.", "Reader");
        book.settings.voice = Some("Anna".into());
        let dir = p.workspace.join("book");
        fs::create_dir_all(dir.join("refs")).unwrap();
        fs::write(dir.join("refs/one.wav"), b"ref").unwrap();
        book.chapters[0].blocks[0].own_ref = Some(sp::OwnRef { file: "one.wav".into(), ..Default::default() });
        crate::speech::save(&p.workspace, "book", &book).unwrap();
        let (name, _) = pack(&p, "book", true).unwrap();
        let path = dir.join("exports").join(name);
        fs::create_dir_all(&q.workspace).unwrap();
        let index = q.workspace.join(".deleted-revisions.json");
        fs::write(&index, b"{").unwrap();
        assert!(unpack_reader(&q, fs::File::open(&path).unwrap()).is_err());
        assert_eq!(fs::read_dir(&q.workspace).unwrap().count(), 1);
        assert_eq!(fs::read(&index).unwrap(), b"{");
        assert!(!q.voices_dir.join("Anna.wav").exists());
        fs::remove_file(index).unwrap();
        let (id, added) = unpack_reader(&q, fs::File::open(path).unwrap()).unwrap();
        assert_eq!(added, ["Anna"]);
        assert_eq!(fs::read(q.workspace.join(&id).join("refs/one.wav")).unwrap(), b"ref");
        crate::speech::load(&q.workspace, &id).unwrap();
    }

    #[test]
    fn reader_preserves_pending_and_failed_takes_across_voice_rename() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let q = paths(&root.path().join("destination"));
        for (dir, data) in [(&p.voices_dir, "source"), (&q.voices_dir, "local")] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("Anna.wav"), data).unwrap();
        }
        let mut book = sp::from_lines("Book", "First.\nSecond.", "Reader");
        book.settings.voice = Some("Anna".into());
        let dir = p.workspace.join("book");
        fs::create_dir_all(dir.join("takes")).unwrap();
        fs::write(dir.join("takes/one.wav"), b"audio").unwrap();
        let keys = jobs::keys_checked(&p, &book).unwrap();
        let digest = sha(b"audio");
        for (i, block) in book.chapters[0].blocks.iter_mut().enumerate() {
            block.active = Some(1);
            block.takes.push(sp::Take {
                n: 1, file: "one.wav".into(), key: keys[&block.id].clone(), source: "own".into(),
                pending_recording: (i == 0).then(|| digest.clone()), ..Default::default()
            });
            if i == 1 {
                block.error = Some(sp::BlockError { key: keys[&block.id].clone(), text: "failed".into() });
            }
        }
        crate::speech::save(&p.workspace, "book", &book).unwrap();
        let (name, _) = pack(&p, "book", true).unwrap();
        let (id, added) = unpack_reader(&q, fs::File::open(dir.join("exports").join(name)).unwrap()).unwrap();
        assert_eq!(added, ["Anna 2"]);
        let copy = crate::speech::load(&q.workspace, &id).unwrap();
        let keys = jobs::keys_checked(&q, &copy).unwrap();
        assert_eq!(copy.chapters[0].blocks[0].takes[0].pending_recording.as_ref(), Some(&digest));
        assert_eq!(fs::read(q.workspace.join(id).join("takes/one.wav")).unwrap(), b"audio");
        for (i, block) in copy.blocks().enumerate() {
            assert_eq!(sp::status_for(&copy, block, &keys[&block.id]), ["pending", "failed"][i]);
            assert!(block.approved_take.is_none());
        }
    }

    #[test]
    fn transfer_preserves_only_matching_sound_keys() {
        let source = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        let p = paths(source.path());
        let q = paths(dest.path());
        for dir in [&p.voices_dir, &q.voices_dir] {
            fs::create_dir(dir).unwrap();
        }
        fs::write(p.voices_dir.join("Анна.wav"), b"source").unwrap();
        fs::write(p.voices_dir.join("Анна.lab"), "reference").unwrap();
        fs::write(q.voices_dir.join("Анна.wav"), b"local").unwrap();
        fs::write(q.voices_dir.join("English.wav"), b"local en").unwrap();
        fs::write(p.voices_dir.join("English.wav"), "en").unwrap();
        fs::write(p.voices_dir.join("Old.wav"), "old").unwrap();
        voices::write_card(&p.voices_dir, "Old", &voices::VoiceCard {
            variant_of: "Анна".into(), variant: "soft".into(), ..Default::default()
        }).unwrap();
        let mut book = sp::from_lines("Book", "One.\nTwo.\nThree.", "Reader");
        book.settings.voice = Some("Анна".into());
        book.settings.lang_voices.insert("en".into(), "English".into());
        book.settings.continuation = true;
        fs::create_dir_all(p.workspace.join("book/takes")).unwrap();
        for (i, b) in book.chapters[0].blocks.iter_mut().enumerate() {
            let file = format!("{i}.wav");
            fs::write(p.workspace.join("book/takes").join(&file), [i as u8]).unwrap();
            b.active = Some(1);
            b.takes.push(sp::Take {
                n: 1, file, voice: "Анна".into(), engine: "higgs".into(),
                text: b.text.clone(), ..Default::default()
            });
        }
        let keys = jobs::keys_checked(&p, &book).unwrap();
        for (i, b) in book.chapters[0].blocks.iter_mut().enumerate() {
            b.takes[0].key = keys[&b.id].clone();
            if i == 0 {
                b.takes.push(sp::Take { n: 2, file: "0.wav".into(), voice: "Old".into(), ..Default::default() });
            } else {
                b.text.push('!');
            }
            if i == 2 {
                b.review = "approved".into();
                b.approved_take = Some(1);
                b.approved_take_inferred = true;
            }
        }
        let check = |paths: &SpeechPaths, book: &SpeechProject| {
            let after = jobs::keys_checked(paths, book).unwrap();
            for (i, b) in book.blocks().enumerate() {
                assert_eq!(after[&b.id] == b.takes[0].key, i == 0);
                assert_eq!(sp::status_for(book, b, &after[&b.id]), ["ready", "stale", "ready"][i]);
                if i != 0 {
                    assert_eq!(b.takes[0].key, keys[&b.id]);
                }
            }
            assert!(book.chapters[0].blocks[2].approved_take_inferred);
        };
        check(&p, &book);
        crate::speech::save(&p.workspace, "book", &book).unwrap();
        for audio in [false, true] {
            let (name, _) = pack(&p, "book", audio).unwrap();
            let bytes = fs::read(p.workspace.join("book/exports").join(name)).unwrap();
            let target = if audio { q.clone() } else { paths(&dest.path().join("empty")) };
            let (id, added) = unpack(&target, &bytes).unwrap();
            let mut copy = crate::speech::load(&target.workspace, &id).unwrap();
            if !audio {
                assert_eq!(added, ["English", "Анна"]);
                assert!(!target.voices_dir.join("Old.wav").exists());
                continue;
            }
            assert_eq!(added, ["English 2", "Old", "Анна 2"]);
            assert_eq!(fs::read(q.voices_dir.join("Анна.wav")).unwrap(), b"local");
            assert_eq!(fs::read(q.voices_dir.join("Анна 2.wav")).unwrap(), b"source");
            assert_eq!(voices::get(&q.voices_dir, "Old").unwrap().card.variant_of, "Анна 2");
            assert_eq!(copy.settings.voice.as_deref(), Some("Анна 2"));
            assert_eq!(copy.settings.lang_voices["en"], "English 2");
            assert!(copy.blocks().all(|b| b.takes[0].voice == "Анна 2"));
            check(&q, &copy);
            copy.settings.params.temperature += 0.1;
            let b = &copy.chapters[0].blocks[0];
            assert_ne!(jobs::keys_checked(&q, &copy).unwrap()[&b.id], b.takes[0].key);
        }
    }

    #[test]
    fn failure_uses_final_selection_even_without_a_verified_legacy_match() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut book = sp::from_lines("Book", "Hello.\nOther.\nReplay only.", "Reader");
        let engine = jobs::engine_tag(&p, &book, "higgs");
        let legacy = sp::indexed_key_v1(&book, &book.chapters[0].blocks[0], "base", &engine, 12.0, "", None);
        let first = &mut book.chapters[0].blocks[0];
        first.active = Some(1);
        first.takes.push(sp::Take {
            n: 1, file: "one.wav".into(), text: first.text.clone(), key: legacy.clone(), engine,
            temperature: 1.0, top_k: 50, top_p: 0.95, ..Default::default()
        });
        first.error = Some(sp::BlockError { key: legacy.clone(), text: "failed".into() });
        let keys = jobs::keys_checked(&p, &book).unwrap();
        let blocks = &mut book.chapters[0].blocks;
        assert_eq!(keys[&blocks[0].id], legacy);
        let second = &mut blocks[1];
        second.active = Some(1);
        second.takes.push(sp::Take { n: 1, file: "two.wav".into(), key: keys[&second.id].clone(), ..Default::default() });
        let third = &mut blocks[2];
        third.error = Some(sp::BlockError { key: keys[&third.id].clone(), text: "stale at source".into() });
        let first_id = blocks[0].id.clone();
        let third_id = blocks[2].id.clone();
        let mut portable = evidence(&p, &book, &[], &[]).unwrap();
        // An error absent from the source proofs becomes eligible only on replay.
        assert!(portable.failures.as_mut().unwrap().remove(&third_id).is_some());
        let mut manifest = Manifest {
            format: FORMAT.into(), version: 3, app_version: "1".into(), created: 1, name: "Book".into(),
            engines: vec![], with_audio: true, voices: vec![], assets: vec![], portable,
        };
        for missing in [false, true] {
            if missing {
                manifest.portable.matches.retain(|m| m.block != first_id);
            } else {
                manifest.portable.matches.iter_mut().find(|m| m.block == first_id).unwrap().digest.clear();
            }
            let verified = verify(&p, &book, &manifest, None).unwrap();
            assert_eq!(verified.matches.len(), 1);
            let failures = verified.failures.as_ref().unwrap();
            assert!(failures.contains_key(&first_id) && !failures.contains_key(&third_id));
            let mut copy = book.clone();
            let before = continuation_sources(&copy, &verified);
            remap(&p, &mut copy, verified, vec![], vec![], before).unwrap();
            let selected = jobs::keys_checked(&p, &copy).unwrap();
            assert_eq!(selected[&first_id], legacy);
            assert_eq!(sp::status_for(&copy, &copy.chapters[0].blocks[0], &selected[&first_id]), "failed");
        }
    }

    #[test]
    fn legacy_selection_requires_the_recorded_parameters_even_when_approved() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let q = paths(&root.path().join("other"));
        fs::create_dir_all(p.workspace.join("old/takes")).unwrap();
        fs::write(p.workspace.join("old/takes/one.wav"), b"recording").unwrap();
        let mut book = sp::from_lines("Book", "Hello.\nHello.", "Reader");
        let engine = jobs::engine_tag(&p, &book, "higgs");
        let legacy = sp::indexed_key_v1(&book, &book.chapters[0].blocks[0], "base", &engine, 12.0, "", None);
        for (i, b) in book.chapters[0].blocks.iter_mut().enumerate() {
            b.active = Some(1);
            b.review = "approved".into();
            b.approved_take = Some(1);
            b.approved_take_inferred = true;
            b.takes.push(sp::Take {
                n: 1, file: "one.wav".into(), text: b.text.clone(), key: legacy.clone(), engine: engine.clone(),
                temperature: 1.0, top_k: if i == 0 { 50 } else { 51 }, top_p: 0.95, ..Default::default()
            });
        }
        let before = jobs::keys_checked(&p, &book).unwrap();
        assert_eq!(before[&book.chapters[0].blocks[0].id], legacy);
        assert_ne!(before[&book.chapters[0].blocks[1].id], legacy);
        crate::speech::save(&p.workspace, "old", &book).unwrap();
        let (name, _) = pack(&p, "old", true).unwrap();
        let bytes = fs::read(p.workspace.join("old/exports").join(name)).unwrap();
        let (id, _) = unpack(&q, &bytes).unwrap();
        let copy = crate::speech::load(&q.workspace, &id).unwrap();
        let after = jobs::keys_checked(&q, &copy).unwrap();
        for (i, b) in copy.blocks().enumerate() {
            assert_eq!(sp::status_for(&copy, b, &after[&b.id]), "ready");
            assert!(b.approved_take_inferred);
            assert_eq!(b.takes[0].key == legacy, i == 1);
            assert_eq!(b.takes[0].key == after[&b.id], i == 0);
        }
    }

    #[test]
    fn replay_rejects_doubled_transcript_with_two_original_owners() {
        use std::io::Write;
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let book = sp::from_text("Book", "Hello.", "Reader");
        let manifest = Manifest {
            format: super::super::FORMAT.into(), version: 2, app_version: "1".into(), created: 1,
            name: "Book".into(), engines: vec![], with_audio: false, voices: vec!["A".into(), "A.mp3".into()],
            assets: vec![], portable: Evidence::default(),
        };
        let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        for name in ["A.wav", "A.mp3.wav", "A.mp3.txt"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(b"reference").unwrap();
        }
        let mut file = zip.finish().unwrap();
        let error = verify(&p, &book, &manifest, Some(&mut file)).unwrap_err();
        assert!(error.contains("ambiguous voice sidecar"), "{error}");
    }

    #[test]
    fn malformed_nested_archive_publishes_nothing() {
        for bad in ["Z.mp3", "Z.json", "Z.words.json", "Z!.wav", "z.wav", "../Z.txt"] {
            let dir = tempfile::tempdir().unwrap();
            let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            for name in ["A.wav", "Z.wav", bad] {
                out.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                out.write_all(b"invalid").unwrap();
            }
            let bytes = out.finish().unwrap().into_inner();
            assert!(voices::http::import_zip_mapped(dir.path(), &bytes).is_err(), "{bad}");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }
}
