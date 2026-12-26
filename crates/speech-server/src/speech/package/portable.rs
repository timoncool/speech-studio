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
        if voices::audio_path(&p.voices_dir, &name).is_none() {
            continue;
        }
        let path = p.voices_dir.join(format!("{name}.json"));
        if path.try_exists().map_err(|e| e.to_string())? {
            let card: voices::VoiceCard = serde_json::from_slice(&fs::read(&path).map_err(|e| e.to_string())?)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if card.kind == "preset" {
                continue;
            }
            if !card.variant_of.is_empty() {
                if !library_voice("", &card.variant_of) || voices::audio_path(&p.voices_dir, &card.variant_of).is_none() {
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
    stamps: BTreeMap<String, Duration>,
    matches: Vec<Match>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Match {
    block: String,
    take: u32,
    digest: String,
}

fn modern_keys(p: &SpeechPaths, project: &SpeechProject) -> Result<BTreeMap<String, String>, String> {
    // Suppress only legacy selection, not active takes: they determine continuation.
    let mut probe = project.clone();
    for b in probe.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
        for t in &mut b.takes {
            t.key.clear();
        }
    }
    jobs::keys_checked(p, &probe)
}

pub(super) fn evidence(p: &SpeechPaths, project: &SpeechProject, names: &[String], assets: &[Asset]) -> Result<Evidence, String> {
    let mut proof = Evidence::default();
    if !project.blocks().any(|b| !b.takes.is_empty()) {
        return Ok(proof);
    }
    if project.blocks().filter_map(|b| project.voice_of(b)).any(|v| v.contains(['/', '\\', ':'])) {
        return Err("invalid reference name".into());
    }
    let current = modern_keys(p, project)?;
    let selected = jobs::keys_checked(p, project)?;
    let identity = sha(&serde_json::to_vec(assets).map_err(|e| e.to_string())?);
    for b in project.blocks().filter(|b| !b.takes.is_empty()) {
        if let Some(name) = project.voice_of(b).filter(|v| library_voice(project.engine_of(b), v)) {
            if !names.contains(&name) {
                continue;
            }
            if !proof.stamps.contains_key(&name) {
                let file = voices::audio_path(&p.voices_dir, &name).ok_or_else(|| format!("missing voice: {name}"))?;
                let time = fs::metadata(&file).and_then(|m| m.modified()).map_err(|e| format!("{}: {e}", file.display()))?;
                proof.stamps.insert(name, time.duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?);
            }
        }
        for take in &b.takes {
            if take.key == current[&b.id] || (b.active == Some(take.n) && take.key == selected[&b.id]) {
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

pub(super) fn verify(p: &SpeechPaths, project: &SpeechProject, manifest: &Manifest, zip: Option<&[u8]>) -> Result<Vec<Match>, String> {
    let replay = tempfile::tempdir().map_err(|e| e.to_string())?;
    let source = SpeechPaths { voices_dir: replay.path().to_owned(), ..p.clone() };
    if let Some(bytes) = zip {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
        archive.validate_header_consistency().map_err(|e| e.to_string())?;
        let mut names = BTreeSet::new();
        let mut files = BTreeSet::new();
        for i in 0..archive.len() {
            let mut file = archive.by_index(i).map_err(|e| e.to_string())?;
            let path = file.name().map_err(|e| e.to_string())?.to_string();
            let (stem, ext) = path.strip_suffix(".words.json").map(|s| (s, "words.json"))
                .or_else(|| path.rsplit_once('.')).ok_or_else(|| t!("speechproj-bad-path", path = path.clone()))?;
            let device = stem.split('.').next().unwrap_or_default().trim_end().to_uppercase();
            if file.is_symlink() || file.is_dir() || path.as_bytes() != file.name_raw()
                || !files.insert(path.to_uppercase()) || !manifest.voices.iter().any(|v| v == stem)
                || path.contains(['/', '\\', ':']) || !super::super::naming::safe_file(&path)
                || matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
                || device.strip_prefix("COM").or_else(|| device.strip_prefix("LPT"))
                    .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
                || path.starts_with('.') || path.ends_with([' ', '.']) {
                return Err(t!("speechproj-bad-path", path = path));
            }
            if matches!(ext, "wav" | "mp3" | "flac" | "m4a" | "ogg") && !names.insert(stem.to_owned()) {
                return Err(format!("{stem}: multiple audio files"));
            }
            let mut out = fs::File::create_new(replay.path().join(&path)).map_err(|e| format!("{path}: {e}"))?;
            std::io::copy(&mut file, &mut out).map_err(|e| format!("{path}: {e}"))?;
        }
        if names.len() != manifest.voices.len() || manifest.voices.iter().any(|v| !names.contains(v)) {
            return Err("voice archive does not match manifest".into());
        }
        if manifest.version >= 3 && names.into_iter().collect::<Vec<_>>() != library_names(&source, project)? {
            return Err("voice archive does not match project".into());
        }
    }
    if manifest.version < 3 || manifest.portable.matches.is_empty() {
        return Ok(Vec::new());
    }
    // Replay the original tag only in isolation. The destination file keeps its own time.
    for (name, stamp) in &manifest.portable.stamps {
        if !manifest.voices.contains(name) {
            return Err(format!("undeclared reference: {name}"));
        }
        let path = voices::audio_path(replay.path(), name).ok_or_else(|| format!("missing reference: {name}"))?;
        let time = UNIX_EPOCH.checked_add(*stamp).ok_or("invalid reference timestamp")?;
        fs::File::options().write(true).open(path).and_then(|f| f.set_modified(time)).map_err(|e| e.to_string())?;
    }
    let replayed = evidence(&source, project, &manifest.voices, &manifest.assets)?;
    let claimed: BTreeSet<_> = manifest.portable.matches.iter().map(|m| (&m.block, m.take, &m.digest)).collect();
    Ok(replayed.matches.into_iter().filter(|m| claimed.contains(&(&m.block, m.take, &m.digest))).collect())
}

pub(super) fn restore(p: &SpeechPaths, project: &mut SpeechProject, zip: Option<&[u8]>, verified: Vec<Match>) -> Result<Vec<String>, String> {
    let mut added = Vec::new();
    let sources = |project: &SpeechProject| sp::continuation_index(project).into_iter()
        .map(|(id, (b, t))| (id.to_owned(), (b.id.clone(), t.n))).collect::<BTreeMap<_, _>>();
    let before = sources(project);
    if let Some(bytes) = zip {
        let (mapped, same) = voices::http::import_zip_mapped(&p.voices_dir, bytes)?;
        added.extend(mapped.iter().map(|(_, to)| to.clone()));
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
    if !verified.is_empty() {
        let after = sources(project);
        let keys = modern_keys(p, project)?;
        let matched: BTreeSet<_> = verified.into_iter().map(|m| (m.block, m.take)).collect();
        for b in project.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
            if before.get(&b.id) == after.get(&b.id) {
                for t in &mut b.takes {
                    if matched.contains(&(b.id.clone(), t.n)) {
                        t.key.clone_from(&keys[&b.id]);
                    }
                }
            }
        }
    }
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::paths;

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
    fn malformed_nested_archive_publishes_nothing() {
        for bad in ["Z.mp3", "Z.json", "Z!.wav", "z.wav", "../Z.txt"] {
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
