
fn comparison_side<'a>(
    p: &'a SpeechPaths, project: &'a SpeechProject, before: &Block, original_key: &str, side: &sp::AbSide,
) -> Result<(Block, KeyBatch<'a>), String> {
    let current = project.blocks().find(|b| b.id == before.id).ok_or_else(|| t!("speech-no-block", id = before.id.clone()))?;
    if !same_selection(current, before) {
        return Err(t!("speech-fragment-edited"));
    }
    let mut batch = KeyBatch::new(p, project)?;
    if batch.key(current, None) != original_key {
        return Err(t!("speech-fragment-edited"));
    }
    let mut block = current.clone();
    block.engine = Some(side.engine.clone());
    if side.voice.is_some() {
        block.voice = side.voice.clone();
    }
    // The continuation index describes the original voice, not a comparison override.
    if project.settings.continuation && project.voice_of(&block) != project.voice_of(current) {
        batch.sources.remove(current.id.as_str());
        if let Some(source) = sp::continuation_source(project, &block) {
            batch.sources.insert(&current.id, source);
        }
    }
    Ok((block, batch))
}

/// A take of block `id` by each side of a blind comparison: the engine and voice set on a copy of the block, the take
/// kept beside the others and the active one left as it was; the answer is the take of each side in order.
pub fn ab_takes(p: &SpeechPaths, pid: &str, id: &str, sides: &[sp::AbSide], progress: &dyn Fn(Value)) -> Result<Value, String> {
    if sides.len() != 2 {
        return Err(t!("speech-ab-two"));
    }
    let mut made = Vec::new();
    let initial = crate::speech::load(&p.workspace, pid)?;
    let before = initial.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let original_key = block_key(p, &initial, before)?;
    for (i, side) in sides.iter().enumerate() {
        if crate::engines::is_cloud(&side.engine) || crate::engines::get(&side.engine).is_none() {
            return Err(t!("speech-ab-engine", engine = side.engine.clone()));
        }
        if crate::jobs::current().is_some_and(|c| c.is_cancelled()) {
            return Err(crate::jobs::CANCELLED.to_string());
        }
        progress(json!({ "type": "progress", "stage": "speech_ab", "msg": t!("speech-ab-side", n = (i + 1) as i64), "pct": (i * 50) as i64 }));
        let project = crate::speech::load(&p.workspace, pid)?;
        let (mut b, mut batch) = comparison_side(p, &project, before, &original_key, side)?;
        let active = b.active.take();
        let (key, snapshot) = batch.attempt_key(&b);
        let snapshot = snapshot?;
        b.active = active;
        // the number seeds and caches the synthesis; the take it makes is numbered under the commit lock, where a
        // recording imported meanwhile is numbered too
        let attempt = last_attempt(&b, 1)?;
        let (samples, _, mut take) = if crate::engines::is_cloud(project.engine_of(&b)) {
            synth_block(p, pid, &project, &b, attempt)
        } else {
            let entries: Vec<_> = batch.compiled.slots.iter().map(|slot| slot.entry.clone()).collect();
            synth_local(p, pid, &project, &b, attempt, &entries, None, snapshot.as_ref())
        }?;
        let n = crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
            let (current, mut batch) = comparison_side(p, fresh, before, &original_key, side)?;
            if let Some(selected) = &snapshot {
                if fresh.voice_of(&current) != project.voice_of(&b) {
                    return Err(t!("render-model-changed"));
                }
                selected.verify(fresh.engine_of(&current), render_preset(fresh, &current), &take.engine)?;
            }
            if batch.key_with_active(&current, None, None).0 != key {
                return Err(t!("speech-fragment-edited"));
            }
            drop(batch);
            let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
            let n = last_attempt(block, 1)?;
            let file = format!("{}-{n}.flac", b.id);
            let path = takes_dir(p, pid).join(&file);
            write_flac(&samples, &path)?;
            take.bytes = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
            take.n = n;
            take.file = file;
            take.key = key;
            take.source = "ab".into();
            block.takes.push(take);
            Ok(n)
        })?;
        made.push(n);
    }
    Ok(json!({ "takes": made }))
}

fn mark_checked(p: &SpeechPaths, pid: &str, checked: &[String], failed: &[String]) -> Result<(), String> {
    mark_checked_for(p, pid, checked, failed, None)
}

fn mark_checked_for(p: &SpeechPaths, pid: &str, checked: &[String], failed: &[String], expected: Option<&SpeechProject>) -> Result<(), String> {
    let before: std::collections::HashMap<_, _> = expected.into_iter().flat_map(|project| project.blocks()).map(|b| (b.id.as_str(), b)).collect();
    crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
        let ids = checked.iter().map(String::as_str).collect();
        let keys = selected_keys(p, fresh, &ids)?;
        let failed: std::collections::HashSet<_> = failed.iter().collect();
        for block in fresh.chapters.iter_mut().flat_map(|chapter| &mut chapter.blocks) {
            let Some(key) = keys.get(&block.id) else { continue };
            if expected.is_some() && !before.get(block.id.as_str()).is_some_and(|b| same_selection(block, b)) {
                continue;
            }
            let failed_here = failed.contains(&block.id);
            mark_block_checked(block, key, failed_here);
        }
        Ok(())
    })
}

fn mark_block_checked(block: &mut Block, key: &str, failed: bool) {
    let Some(take) = block.active.and_then(|n| block.takes.iter().find(|t| t.n == n)) else { return };
    if stale(take, key) || sp::active_approved(block) {
        return;
    }
    let Some(qc) = &take.qc else { return };
    if !failed {
        if qc.ok() && block.error.as_ref().is_some_and(|e| e.key == key) {
            block.error = None;
        }
        return;
    }
    if qc.ok() {
        return;
    }
    block.error = Some(sp::BlockError { key: key.to_string(), text: check_error(qc) });
}

fn check_error(qc: &crate::audio::qc::Check) -> String {
    if qc.text_checked && !qc.passed {
        t!("speech-qc-failed", heard = qc.heard.clone())
    } else if qc.similar == Some(false) {
        t!("speech-qc-unlike", similarity = format!("{:.2}", qc.similarity.unwrap_or(0.0)))
    } else {
        t!("speech-qc-defects", list = crate::audio::qc::issue_names(&qc.issues))
    }
}

enum ReviewSource {
    Planned(TakeAudio),
    Pending(CheckSource),
}

#[derive(Default)]
struct ReviewBatch {
    made: BTreeMap<String, Vec<u32>>,
    sources: BTreeMap<String, ReviewSource>,
    #[cfg(test)]
    recognise: Option<fn(&Path) -> Result<crate::app::recognition::Heard, String>>,
}

/// The ready blocks' takes checked by recognition after the fact: those of `ids`, or every one not checked yet.
pub fn check_ready(p: &SpeechPaths, pid: &str, ids: Option<&[String]>, progress: &dyn Fn(Value)) -> Result<Value, String> {
    review_ready(p, pid, ids, progress, &KEY_CACHE, ReviewBatch::default())
}

fn review_ready(
    p: &SpeechPaths, pid: &str, ids: Option<&[String]>,
    progress: &dyn Fn(Value), cache: &KeyLru, mut batch: ReviewBatch,
) -> Result<Value, String> {
    let (project, revision) = load_for_checks(p, pid)?;
    if ids == Some(&[]) {
        return Ok(json!({ "checked": 0, "failed": [] }));
    }
    let selected = ids.map(|ids| ids.iter().map(String::as_str).collect());
    let snapshot = CheckSnapshot::new(p, &project, selected.as_ref(), CheckScope::Review, pid, cache, revision)?;
    for entry in &snapshot.blocks {
        let (b, key) = (entry.block, entry.key.as_str());
        let Some(take) = b.active.and_then(|n| entry.take(n)) else { continue };
        if stale(take, key) || take.pending_recording.is_some() {
            continue;
        }
        // A current failed take is reviewable only with a prior verdict, unless explicitly approved.
        let approved = sp::active_approved(b);
        if (!approved && take.qc.is_none() && b.error.as_ref().is_some_and(|error| error.key == key))
            || (ids.is_none() && (approved || take.qc.as_ref().is_some_and(|c| c.text_checked))) {
            continue;
        }
        crate::jobs::check_cancelled()?;
        let path = takes_dir(p, pid).join(&take.file);
        let source = match std::fs::metadata(&path) {
            Ok(meta) if !meta.is_file() || meta.len() == 0 || (take.bytes != 0 && meta.len() != take.bytes) => continue,
            Ok(meta) => TakeAudio { path, len: meta.len(), modified: meta.modified().ok() },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        batch.sources.insert(b.id.clone(), ReviewSource::Planned(source));
        batch.made.insert(b.id.clone(), vec![take.n]);
    }
    let (checked, failed) = run_checks(pid, &snapshot, &batch.made, true, progress, None, Some(&batch), #[cfg(test)] batch.recognise)?;
    Ok(json!({ "checked": checked, "failed": failed }))
}

#[cfg(test)]
mod review {
    use super::*;
    use crate::audio::qc::Check;
    use std::fs;

    const TEXT: &str = "кот дом сад лес снег дождь поле река гора море";
    const HEARD: &str = "кот дом сад лес снег дождь поле река";

    fn listen(file: &Path) -> Result<crate::app::recognition::Heard, String> {
        assert!(file.is_file());
        Ok(crate::app::recognition::Heard { text: HEARD.into(), words: Vec::new() })
    }

    fn fixture(root: &Path) -> SpeechPaths {
        let p = SpeechPaths {
            repo_root: root.into(), workspace: root.join("ws"),
            voices_dir: root.join("voices"), models_root: root.join("models"),
        };
        fs::create_dir_all(&p.models_root).unwrap();
        fs::write(p.models_root.join("active.json"), r#"{"asr_backend":"cpu","asr_engine":"gigaam","asr":"v4"}"#).unwrap();
        let mut project = sp::from_text("Book", TEXT, "N");
        project.settings.lang = "ru".into();
        project.settings.qc.heuristics.clear();
        project.settings.qc.strictness = "strict".into();
        let dir = takes_dir(&p, "test");
        fs::create_dir_all(&dir).unwrap();
        let key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        let mut template = project.chapters[0].blocks.remove(0);
        template.active = Some(1);
        template.note = "keep".into();
        for id in ["good", "bad", "new", "pending", "hidden", "missing", "modified", "stale", "approved", "old", "other"] {
            let mut b = template.clone();
            b.id = id.into();
            b.hidden = id == "hidden";
            let file = format!("{id}.wav");
            let path = dir.join(&file);
            crate::audio::wavio::write_mono_f32(&path, &vec![0.3; SR as usize], SR).unwrap();
            let bytes = fs::metadata(&path).unwrap().len();
            if id == "missing" {
                fs::remove_file(path).unwrap();
            }
            let qc = Check { text_checked: true, passed: id != "bad", heard: "old".into(), ..Default::default() };
            if id == "bad" {
                b.error = Some(sp::BlockError { key: key.clone(), text: check_error(&qc) });
            }
            if id == "other" {
                b.error = Some(sp::BlockError { key: key.clone(), text: "synthesis".into() });
            }
            if matches!(id, "approved" | "old") {
                b.review = "approved".into();
                b.approved_take = Some(1);
                b.pinned = Some(1);
            }
            if id == "pending" {
                b.active = None;
            } else {
                b.takes.push(Take {
                    n: 1, file, bytes: bytes + u64::from(id == "modified"), duration: 1.0,
                    cut: Some([0.1, 0.9]), text: TEXT.into(), spoken_text: Some(TEXT.into()),
                    key: if matches!(id, "old" | "stale") { "old".into() } else { key.clone() },
                    qc: (id != "new").then_some(qc), ..Default::default()
                });
            }
            project.chapters[0].blocks.push(b);
        }
        crate::speech::save(&p.workspace, "test", &project).unwrap();
        p
    }

    #[test]
    fn metadata_error_precedes_language_planning_and_other_verdicts() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let file = "invalid\0.wav";
        crate::speech::edit(&p.workspace, "test", |project| {
            let take = &mut project.block_mut("new").unwrap().takes[0];
            take.file = file.into();
            take.spoken_lang = Some("de".into());
        }).unwrap();
        let before = crate::speech::load(&p.workspace, "test").unwrap();
        let path = takes_dir(&p, "test").join(file);
        let reason = fs::metadata(&path).unwrap_err();
        assert_ne!(reason.kind(), std::io::ErrorKind::NotFound);
        let ids = ["good".into(), "new".into()];
        batch_tests::QC_CAPTURES.set(0);
        let error = review_ready(&p, "test", Some(&ids), &|_| panic!("unexpected progress"), &KEY_CACHE,
            ReviewBatch { recognise: Some(listen), ..Default::default() }).unwrap_err();
        assert_eq!(error, format!("{}: {reason}", path.display()));
        assert_eq!(batch_tests::QC_CAPTURES.get(), 0);
        assert_eq!(crate::speech::load(&p.workspace, "test").unwrap(), before);
    }

    #[test]
    fn judgment_uses_voice_measurements_replaced_without_a_revision() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, "test").unwrap();
        project.settings.qc.heuristics = vec!["loudness".into()];
        let samples: Vec<_> = (0..SR).map(|i| 0.2 * (i as f32 * 0.12).sin()).collect();
        let audio = takes_dir(&p, "test").join("new.wav");
        crate::audio::wavio::write_mono_f32(&audio, &samples, SR).unwrap();
        let level = crate::audio::flags::measure(&samples, SR, false, false).lufs.unwrap();
        let set_level = |project: &mut SpeechProject, value| {
            for b in &mut project.chapters[0].blocks {
                if let Some(qc) = b.takes.first_mut().and_then(|t| t.qc.as_mut()) {
                    qc.lufs = Some(value);
                }
            }
        };
        set_level(&mut project, level + 12.0);
        crate::speech::save(&p.workspace, "test", &project).unwrap();
        let revision = crate::app::project_revision_at(&p.workspace.join("test")).unwrap();
        set_level(&mut project, level - 12.0);
        let replace = |_: Value| {
            fs::write(crate::speech::project_path(&p.workspace, "test"), serde_json::to_vec(&project).unwrap()).unwrap();
            assert_eq!(crate::app::project_revision_at(&p.workspace.join("test")).unwrap(), revision);
        };
        let result = review_ready(&p, "test", Some(&["new".into()]), &replace, &KeyLru::default(),
            ReviewBatch { recognise: Some(listen), ..Default::default() }).unwrap();
        assert_eq!(result["checked"], 1);
        let mut saved = crate::speech::load(&p.workspace, "test").unwrap();
        let notes = &saved.block_mut("new").unwrap().takes[0].qc.as_ref().unwrap().notes;
        assert!(notes.iter().any(|s| s == "loud") && !notes.iter().any(|s| s == "quiet"), "{notes:?}");
    }

    #[test]
    fn unversioned_target_edit_is_a_per_take_error_not_a_publication_failure() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, "test").unwrap();
        project.block_mut("good").unwrap().text = "Another sentence.".into();
        let changed = std::cell::Cell::new(false);
        let replace = |_: Value| {
            if !changed.replace(true) {
                fs::write(crate::speech::project_path(&p.workspace, "test"), serde_json::to_vec(&project).unwrap()).unwrap();
            }
        };
        let ids = ["good".into(), "new".into()];
        let error = review_ready(&p, "test", Some(&ids), &replace, &KeyLru::default(),
            ReviewBatch { recognise: Some(listen), ..Default::default() }).unwrap_err();
        assert_eq!(error, "good/1: good: block changed during check");
        let mut saved = crate::speech::load(&p.workspace, "test").unwrap();
        assert_eq!(saved.block_mut("good").unwrap(), project.block_mut("good").unwrap());
        assert_eq!(saved.block_mut("new").unwrap().takes[0].qc.as_ref().unwrap().heard, HEARD);
    }

    #[test]
    fn inherited_cloud_voice_error_does_not_cancel_the_next_verdict() {
        let _language = crate::i18n::test_language("ru");
        for (provider, setting, expected) in [
            ("google", "google_tts_model", t!("google-no-voice")),
            ("openrouter", "or_tts_model", t!("cloud-tts-no-voice")),
        ] {
            let root = tempfile::tempdir().unwrap();
            let p = fixture(root.path());
            let mut project = crate::speech::load(&p.workspace, "test").unwrap();
            project.settings.engine = provider.into();
            project.block_mut("new").unwrap().engine = Some("higgs".into());
            let keys = keys_checked(&p, &project).unwrap();
            for (id, engine) in [("good", provider), ("new", "higgs")] {
                let block = project.blocks().find(|b| b.id == id).unwrap();
                assert_eq!(project.engine_of(block), engine);
                assert_eq!(keys[id].len(), 20);
                project.block_mut(id).unwrap().takes[0].key = keys[id].clone();
            }
            crate::speech::save(&p.workspace, "test", &project).unwrap();
            let replace = |_: Value| {
                let mut settings = json!({"asr_backend":"cpu","asr_engine":"gigaam","asr":"v4"});
                settings[setting] = json!("unknown-synthetic-model");
                fs::write(p.models_root.join("active.json"), serde_json::to_vec(&settings).unwrap()).unwrap();
            };
            let ids = ["good".into(), "new".into()];
            let error = review_ready(&p, "test", Some(&ids), &replace, &KeyLru::default(),
                ReviewBatch { recognise: Some(listen), ..Default::default() }).unwrap_err();
            assert_eq!(error, format!("good/1: {expected}"));
            let mut saved = crate::speech::load(&p.workspace, "test").unwrap();
            assert_eq!(saved.block_mut("good").unwrap(), project.block_mut("good").unwrap());
            assert_eq!(saved.block_mut("new").unwrap().takes[0].qc.as_ref().unwrap().heard, HEARD);
        }
    }

    #[test]
    fn unversioned_normalization_edit_cannot_publish_obsolete_legacy_words() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, "test").unwrap();
        let block = project.block_mut("new").unwrap();
        block.text = "В доме 42 окна.".into();
        block.takes[0].text = block.text.clone();
        block.takes[0].spoken_text = None;
        let key = keys_checked(&p, &project).unwrap()["new"].clone();
        project.block_mut("new").unwrap().takes[0].key = key.clone();
        let words = |book: &SpeechProject| {
            let b = book.blocks().find(|b| b.id == "new").unwrap();
            take_transcript(&p, book, b, &b.takes[0], &[]).unwrap()
        };
        let original = words(&project);
        crate::speech::save(&p.workspace, "test", &project).unwrap();
        project.settings.normalize_off.push("numbers".into());
        assert_ne!(words(&project), original);
        assert_eq!(keys_checked(&p, &project).unwrap()["new"], key);
        let replace = |_: Value| {
            fs::write(crate::speech::project_path(&p.workspace, "test"), serde_json::to_vec(&project).unwrap()).unwrap();
        };
        let error = review_ready(&p, "test", Some(&["new".into()]), &replace, &KeyLru::default(),
            ReviewBatch { recognise: Some(listen), ..Default::default() }).unwrap_err();
        assert_eq!(error, "new: block changed during check");
        assert_eq!(crate::speech::load(&p.workspace, "test").unwrap(), project);
    }

    #[test]
    fn missing_pending_block_precedes_a_broken_global_dictionary() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, "test").unwrap();
        let block = project.block_mut("new").unwrap();
        block.takes[0].source = "own".into();
        block.takes[0].pending_recording = Some("pending".into());
        let pending = block.clone();
        crate::speech::save(&p.workspace, "test", &project).unwrap();
        let path = crate::text::pron_dict::global_path(&p.repo_root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{").unwrap();
        let check = || check_recording(&p, "test", &pending, &pending.takes[0], Some(listen)).unwrap_err();
        let dictionary_error = keys_checked(&p, &project).unwrap_err();
        assert!(dictionary_error.contains(&path.display().to_string()));
        assert_eq!(check(), dictionary_error);
        project.chapters[0].blocks.retain(|b| b.id != pending.id);
        crate::speech::save(&p.workspace, "test", &project).unwrap();
        assert_eq!(check(), t!("speech-recording-edited"));
    }

    #[test]
    fn cached_review_resolves_requested_ids_and_take_numbers_after_unversioned_replacement() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let cache = KeyLru::default();
        let path = crate::speech::project_path(&p.workspace, "test");
        let revision = crate::app::project_revision_at(&p.workspace.join("test")).unwrap();
        let mut project = crate::speech::load(&p.workspace, "test").unwrap();
        project.chapters[0].blocks.truncate(3);
        let mut target = project.block_mut("new").unwrap().clone();
        target.takes[0].pending_recording = Some("pending".into());
        let mut other = target.takes[0].clone();
        other.n = 2;
        other.pending_recording = None;
        target.takes.push(other);
        *project.block_mut("new").unwrap() = target.clone();
        let run = |book: &SpeechProject| {
            fs::write(&path, serde_json::to_vec(book).unwrap()).unwrap();
            assert_eq!(crate::app::project_revision_at(&p.workspace.join("test")).unwrap(), revision);
            review_ready(&p, "test", Some(&["new".into()]), &|_| {}, &cache,
                ReviewBatch { recognise: Some(listen), ..Default::default() }).unwrap()
        };
        assert_eq!(run(&project)["checked"], 0);
        project.chapters[0].blocks.swap(0, 2);
        assert_eq!(run(&project)["checked"], 0, "good is now at the cached position");
        project.block_mut("new").unwrap().takes.swap(0, 1);
        assert_eq!(run(&project)["checked"], 0, "take 2 must not stand in for pending take 1");
        project.block_mut("new").unwrap().takes.pop();
        assert_eq!(run(&project)["checked"], 0, "active take removed");
        project.chapters[0].blocks.remove(0);
        assert_eq!(run(&project)["checked"], 0, "block removed");
        project.chapters[0].blocks.insert(0, target);
        project.block_mut("new").unwrap().hidden = true;
        project.block_mut("new").unwrap().active = Some(2);
        assert_eq!(run(&project)["checked"], 0);
        project.block_mut("new").unwrap().hidden = false;
        assert_eq!(run(&project)["checked"], 1);
        let mut saved = crate::speech::load(&p.workspace, "test").unwrap();
        assert!(saved.block_mut("new").unwrap().takes[1].qc.is_some());
        assert_eq!(saved.block_mut("good").unwrap(), project.block_mut("good").unwrap());
    }

    #[test]
    fn unversioned_predecessor_change_invalidates_publication_and_the_next_review() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let cache = KeyLru::default();
        let mut project = crate::speech::load(&p.workspace, "test").unwrap();
        project.chapters[0].blocks.truncate(3);
        project.settings.continuation = true;
        let original = keys_checked(&p, &project).unwrap()["new"].clone();
        project.block_mut("new").unwrap().takes[0].key = original.clone();
        crate::speech::save(&p.workspace, "test", &project).unwrap();
        let revision = crate::app::project_revision_at(&p.workspace.join("test")).unwrap();
        let path = crate::speech::project_path(&p.workspace, "test");
        let review = |progress: &dyn Fn(Value)| review_ready(&p, "test", Some(&["new".into()]), progress, &cache,
            ReviewBatch { recognise: Some(listen), ..Default::default() });
        project.block_mut("bad").unwrap().hidden = true;
        assert_ne!(keys_checked(&p, &project).unwrap()["new"], original);
        let replace = |_: Value| fs::write(&path, serde_json::to_vec(&project).unwrap()).unwrap();
        assert_eq!(review(&replace).unwrap_err(), "new: block changed during check");
        assert_eq!(crate::speech::load(&p.workspace, "test").unwrap(), project);
        assert_eq!(review(&|_| panic!("stale continuation")).unwrap()["checked"], 0);
        project.block_mut("bad").unwrap().hidden = false;
        project.block_mut("bad").unwrap().takes.clear();
        fs::write(&path, serde_json::to_vec(&project).unwrap()).unwrap();
        assert_eq!(review(&|_| panic!("removed source")).unwrap()["checked"], 0);
        assert_eq!(crate::app::project_revision_at(&p.workspace.join("test")).unwrap(), revision);
    }

    #[test]
    fn own_reference_replacement_cannot_publish_with_the_same_key() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let mut book = crate::speech::load(&p.workspace, "test").unwrap();
        let dir = p.workspace.join("test").join("refs");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("own.wav");
        fs::write(&path, b"aaaa").unwrap();
        let before = take_audio(&path).unwrap();
        book.block_mut("new").unwrap().own_ref = Some(sp::OwnRef {
            file: "own.wav".into(), text: "source".into(), whole: true,
        });
        let key = keys_checked(&p, &book).unwrap()["new"].clone();
        book.block_mut("new").unwrap().takes[0].key = key.clone();
        crate::speech::save(&p.workspace, "test", &book).unwrap();
        let cache = KeyLru::default();
        let review = |progress: &dyn Fn(Value)| review_ready(&p, "test", Some(&["new".into()]), progress, &cache,
            ReviewBatch { recognise: Some(listen), ..Default::default() });
        let change = |_: Value| {
            fs::write(&path, b"bbbb").unwrap();
            fs::File::options().write(true).open(&path).unwrap().set_modified(before.modified.unwrap()).unwrap();
            assert!(take_audio(&path).unwrap() == before);
        };
        assert_eq!(review(&change).unwrap_err(), "new: block changed during check");
        assert_eq!(crate::speech::load(&p.workspace, "test").unwrap(), book);
        assert_eq!(keys_checked(&p, &book).unwrap()["new"], key);
        assert_eq!(review(&|_| {}).unwrap()["checked"], 1);
    }

    #[test]
    fn deleting_a_queued_predecessor_also_rejects_its_dependent_review() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let mut book = crate::speech::load(&p.workspace, "test").unwrap();
        book.chapters[0].blocks.truncate(3);
        book.settings.continuation = true;
        let keys = keys_checked(&p, &book).unwrap();
        let ids = ["bad", "new"].map(String::from);
        for id in &ids {
            let block = book.block_mut(id).unwrap();
            block.takes[0].key = keys[id].clone();
            block.takes[0].qc = None;
            block.error = None;
        }
        crate::speech::save(&p.workspace, "test", &book).unwrap();
        let revision = crate::app::project_revision_at(&p.workspace.join("test")).unwrap();
        let path = takes_dir(&p, "test").join("bad.wav");
        let remove = |event: Value| {
            if event["pct"] == 0 {
                fs::remove_file(&path).unwrap();
            }
        };
        let error = review_ready(&p, "test", Some(&ids), &remove, &KeyLru::default(),
            ReviewBatch { recognise: Some(listen), ..Default::default() }).unwrap_err();
        assert_eq!(error.lines().count(), 2, "{error}");
        assert!(error.starts_with("bad/1:"), "{error}");
        assert_eq!(error.lines().nth(1), Some("new: block changed during check"));
        assert_eq!(crate::app::project_revision_at(&p.workspace.join("test")).unwrap(), revision);
        assert_eq!(crate::speech::load(&p.workspace, "test").unwrap(), book);
    }

    #[test]
    fn continuation_requires_the_same_recording_and_transcript_not_just_the_filename() {
        for edit in ["audio", "spoken", "legacy", "short", "long", "from_short", "from_long"] {
            let root = tempfile::tempdir().unwrap();
            let p = fixture(root.path());
            let mut book = crate::speech::load(&p.workspace, "test").unwrap();
            book.chapters[0].blocks.truncate(3);
            book.settings.continuation = true;
            let upper = ref_limit(&p.models_root) + 0.5;
            let durations = match edit {
                "short" => Some((1.0, 0.5)),
                "long" => Some((1.0, upper + 0.001)),
                "from_short" => Some((0.5, 0.501)),
                "from_long" => Some((upper + 0.001, upper)),
                _ => None,
            };
            book.settings.engine = if let Some((before, _)) = durations {
                let take = &mut book.block_mut("bad").unwrap().takes[0];
                take.cut = None;
                take.duration = before;
                "higgs".into()
            } else {
                crate::engines::models::DRAMA_TTS.into()
            };
            if edit == "legacy" {
                book.block_mut("bad").unwrap().takes[0].spoken_text = None;
            }
            let key = keys_checked(&p, &book).unwrap()["new"].clone();
            book.block_mut("new").unwrap().takes[0].key = key.clone();
            crate::speech::save(&p.workspace, "test", &book).unwrap();
            let path = takes_dir(&p, "test").join("bad.wav");
            let before = take_audio(&path).unwrap();
            let cache = KeyLru::default();
            let review = |progress: &dyn Fn(Value)| review_ready(&p, "test", Some(&["new".into()]), progress, &cache,
                ReviewBatch { recognise: Some(listen), ..Default::default() });
            let change = |_: Value| {
                if edit == "audio" {
                    crate::audio::wavio::write_mono_f32(&path, &vec![0.2; SR as usize], SR).unwrap();
                    fs::File::options().write(true).open(&path).unwrap().set_modified(before.modified.unwrap()).unwrap();
                    assert!(take_audio(&path).unwrap() == before);
                } else {
                    let mut edited = book.clone();
                    let take = &mut edited.block_mut("bad").unwrap().takes[0];
                    if edit == "spoken" {
                        take.spoken_text = Some("другой текст".into());
                    } else if let Some((_, after)) = durations {
                        take.duration = after;
                    } else {
                        take.text = "другой текст".into();
                    }
                    fs::write(crate::speech::project_path(&p.workspace, "test"), serde_json::to_vec(&edited).unwrap()).unwrap();
                }
            };
            assert_eq!(review(&change).unwrap_err(), "new: block changed during check", "{edit}");
            let mut fresh = crate::speech::load(&p.workspace, "test").unwrap();
            assert_eq!(keys_checked(&p, &fresh).unwrap()["new"], key);
            assert!(fresh.block_mut("new").unwrap().takes[0].qc.is_none());
            assert_eq!(review(&|_| {}).unwrap()["checked"], 1);
        }
    }

    #[test]
    fn saved_words_cannot_publish_after_drama_becomes_silent_without_a_key_change() {
        use crate::text::pron_dict::{self, Entry};
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, "test").unwrap();
        let block = project.block_mut("new").unwrap();
        block.engine = Some(crate::engines::models::DRAMA_TTS.into());
        block.text = r#"<say-as interpret-as="characters">ZX</say-as>"#.into();
        block.takes[0].text = block.text.clone();
        block.takes[0].spoken_text = Some("Z X".into());
        let key = keys_checked(&p, &project).unwrap()["new"].clone();
        project.block_mut("new").unwrap().takes[0].key = key.clone();
        crate::speech::save(&p.workspace, "test", &project).unwrap();
        let quiet = |_: Value| {
            let rules = ["Z", "X"].map(|letter| Entry {
                id: letter.into(), find: letter.into(), say: "(тихо)".into(), ..Default::default()
            });
            pron_dict::save_global(&p.repo_root, &rules).unwrap();
        };
        let cache = KeyLru::default();
        let review = |progress: &dyn Fn(Value)| review_ready(&p, "test", Some(&["new".into()]), progress, &cache,
            ReviewBatch { recognise: Some(listen), ..Default::default() });
        assert_eq!(review(&quiet).unwrap_err(), "new: block changed during check");
        assert_eq!(keys_checked(&p, &project).unwrap()["new"], key);
        assert_eq!(crate::speech::load(&p.workspace, "test").unwrap(), project);
        assert_eq!(review(&|_| panic!("silent review")).unwrap()["checked"], 0);
        let block = project.block_mut("new").unwrap();
        assert!(CheckScope::Takes.includes(block, block.takes.first(), true, || false));
        block.review = "approved".into();
        block.approved_take = Some(1);
        assert!(!CheckScope::Rendered.includes(block, block.takes.first(), true, || false));
        crate::speech::save(&p.workspace, "test", &project).unwrap();
        assert_eq!(review(&|_| {}).unwrap()["checked"], 1);
    }

    #[test]
    fn pending_recording_is_verified_before_language_support() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let path = takes_dir(&p, "test").join("new.wav");
        let digest = crate::setup::sha256_file(&path, &|| false).unwrap().unwrap();
        crate::speech::edit(&p.workspace, "test", |project| {
            let take = &mut project.block_mut("new").unwrap().takes[0];
            take.source = "own".into();
            take.spoken_lang = Some("de".into());
            take.pending_recording = Some(digest);
            take.cut = None;
        }).unwrap();
        let project = crate::speech::load(&p.workspace, "test").unwrap();
        let block = project.blocks().find(|b| b.id == "new").unwrap();
        let check = || check_recording(&p, "test", block, &block.takes[0], Some(listen)).unwrap_err();
        assert!(check().contains("de"));
        crate::audio::wavio::write_mono_f32(&path, &vec![0.1; SR as usize], SR).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), block.takes[0].bytes);
        assert_eq!(check(), t!("speech-recording-edited"));
        assert_eq!(crate::speech::load(&p.workspace, "test").unwrap(), project);
    }

    #[test]
    fn pending_recording_replaced_during_recognition_keeps_the_import_error() {
        let _language = crate::i18n::test_language("ru");
        thread_local! {
            static ORIGINAL: std::cell::OnceCell<PathBuf> = const { std::cell::OnceCell::new() };
        }
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let path = takes_dir(&p, "test").join("new.wav");
        let digest = crate::setup::sha256_file(&path, &|| false).unwrap().unwrap();
        crate::speech::edit(&p.workspace, "test", |project| {
            let take = &mut project.block_mut("new").unwrap().takes[0];
            take.source = "own".into();
            take.pending_recording = Some(digest);
            take.spoken_lang = Some("ru".into());
            take.cut = None;
        }).unwrap();
        let project = crate::speech::load(&p.workspace, "test").unwrap();
        let block = project.blocks().find(|b| b.id == "new").unwrap();
        let unrelated = check_recording(&p, "test", block, &block.takes[0], Some(|_| {
            Err(t!("speech-recording-edited"))
        })).unwrap_err();
        assert_eq!(unrelated, format!("new/1: {}", t!("speech-recording-edited")));
        ORIGINAL.with(|original| original.set(path.clone()).unwrap());
        let error = check_recording(&p, "test", block, &block.takes[0], Some(|file| {
            let original = ORIGINAL.with(|original| original.get().unwrap().clone());
            assert_ne!(file, original.as_path());
            let before = take_audio(&original).unwrap();
            crate::audio::wavio::write_mono_f32(&original, &vec![0.1; SR as usize], SR).unwrap();
            fs::File::options().write(true).open(&original).unwrap().set_modified(before.modified.unwrap()).unwrap();
            assert!(take_audio(&original).unwrap() == before);
            assert_ne!(fs::read(&original).unwrap(), fs::read(file).unwrap());
            listen(file)
        })).unwrap_err();
        assert_eq!(error, t!("speech-recording-edited"));
        assert_ne!(crate::setup::sha256_file(&path, &|| false).unwrap(), block.takes[0].pending_recording);
        assert_eq!(crate::speech::load(&p.workspace, "test").unwrap(), project);
    }

    #[test]
    fn malformed_dictionary_at_legacy_judgment_preserves_each_take_error() {
        use crate::text::pron_dict;
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        pron_dict::save_global(&p.repo_root, &[]).unwrap();
        let path = pron_dict::global_path(&p.repo_root);
        crate::speech::edit(&p.workspace, "test", |project| {
            project.block_mut("good").unwrap().takes[0].cut = None;
            for id in ["new", "other"] {
                project.block_mut(id).unwrap().takes[0].spoken_text = None;
            }
        }).unwrap();
        let before = crate::speech::load(&p.workspace, "test").unwrap();
        let progress = |_: Value| fs::write(&path, "{").unwrap();
        let ids = ["good", "new", "other"].map(String::from);
        let error = review_ready(&p, "test", Some(&ids), &progress, &KeyLru::default(), ReviewBatch {
            recognise: Some(|file| {
                if file.ends_with("good.wav") { Err("recognition failed".into()) } else { listen(file) }
            }),
            ..Default::default()
        }).unwrap_err();
        let cause = checked_dictionary(&p, &before).unwrap_err();
        assert!(cause.contains(&path.display().to_string()));
        assert_eq!(error, format!("good/1: recognition failed\nnew/1: {cause}\nother/1: {cause}"));
        assert_eq!(crate::speech::load(&p.workspace, "test").unwrap(), before);
    }

    #[test]
    fn legacy_validation_reuses_an_invalid_rule_only_until_the_dictionary_is_repaired() {
        let _language = crate::i18n::test_language("ru");
        use crate::text::pron_dict;
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let ids = ["good", "new", "other"].map(String::from);
        crate::speech::edit(&p.workspace, "test", |project| {
            for id in &ids {
                project.block_mut(id).unwrap().takes[0].spoken_text = None;
            }
        }).unwrap();
        let mut before = crate::speech::load(&p.workspace, "test").unwrap();
        let path = pron_dict::global_path(&p.repo_root);
        pron_dict::save_global(&p.repo_root, &[]).unwrap();
        let invalid = json!({"version": 1, "entries": [{"id":"broken","kind":"regex","find":"(","say":"x"}]});
        fs::write(&path, serde_json::to_vec(&invalid).unwrap()).unwrap();
        let cause = checked_dictionary(&p, &before).unwrap_err();
        pron_dict::save_global(&p.repo_root, &[]).unwrap();
        let progress = |event: Value| {
            if event["pct"] == 0 {
                fs::write(&path, serde_json::to_vec(&invalid).unwrap()).unwrap();
            } else if event["pct"] == 66 {
                pron_dict::save_global(&p.repo_root, &[]).unwrap();
            }
        };
        batch_tests::QC_DICT_VALIDATIONS.set(0);
        let error = review_ready(&p, "test", Some(&ids), &progress, &KeyLru::default(),
            ReviewBatch { recognise: Some(listen), ..Default::default() }).unwrap_err();
        assert_eq!(error, format!("good/1: {cause}\nnew/1: {cause}"));
        assert_eq!(batch_tests::QC_DICT_VALIDATIONS.get(), 1);
        let mut saved = crate::speech::load(&p.workspace, "test").unwrap();
        for id in ["good", "new"] {
            assert_eq!(saved.block_mut(id).unwrap(), before.block_mut(id).unwrap());
        }
        assert_eq!(saved.block_mut("other").unwrap().takes[0].qc.as_ref().unwrap().heard, HEARD);
    }

    #[test]
    fn saved_and_legacy_reviews_share_storage_rules_across_json_representations() {
        use crate::text::pron_dict::Entry;

        let _language = crate::i18n::test_language("ru");
        for legacy in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let p = fixture(root.path());
            let rule = Entry { id: "animal".into(), find: "кот".into(), say: "кит".into(), ..Default::default() };
            let mut book = crate::speech::load(&p.workspace, "test").unwrap();
            book.dictionary.push(rule.clone());
            let key = keys_checked(&p, &book).unwrap()["new"].clone();
            let take = &mut book.block_mut("new").unwrap().takes[0];
            take.key = key;
            take.spoken_text = (!legacy).then(|| TEXT.replace("кот", "кит"));
            crate::speech::save(&p.workspace, "test", &book).unwrap();
            let path = p.workspace.join("test").join("dictionary.json");
            let run = |progress: &dyn Fn(Value)| review_ready(
                &p, "test", Some(&["new".into()]), progress, &KeyLru::default(),
                ReviewBatch { recognise: Some(listen), ..Default::default() },
            );
            for json in [
                serde_json::to_string(std::slice::from_ref(&rule)).unwrap(),
                serde_json::to_string_pretty(std::slice::from_ref(&rule)).unwrap(),
                r#"[{"say":"кит","id":"animal","find":"кот"}]"#.to_string(),
            ] {
                fs::write(&path, &json).unwrap();
                let (plan, _) = load_for_checks(&p, "test").unwrap();
                let evidence = DictionaryEvidence::planned(&plan).unwrap();
                let mut slot = None;
                let raw = blake3::hash(json.as_bytes());
                batch_tests::QC_SIDECAR_ENTRIES.set(0);
                for _ in 0..20 {
                    let seen = CheckRevision::current(&mut slot, &p, "test", true, Some((&plan, evidence))).unwrap();
                    assert!(seen.dictionary == DictionaryEvidence::Planned(evidence));
                    assert!(seen.project.dictionary.is_empty());
                    assert_eq!(seen.sidecar_digest, Some(raw));
                }
                assert_eq!(batch_tests::QC_SIDECAR_ENTRIES.get(), usize::from(raw != evidence));
                assert_eq!(run(&|_| {}).unwrap()["checked"], 1);
                let changed = json.replace("кит", "лис");
                assert_eq!(changed.len(), json.len());
                let modified = fs::metadata(&path).unwrap().modified().unwrap();
                let error = run(&|_| {
                    fs::write(&path, &changed).unwrap();
                    fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
                }).unwrap_err();
                assert_eq!(error, "new: block changed during check");
                fs::write(&path, &json).unwrap();
                let error = run(&|_| fs::write(&path, "{").unwrap()).unwrap_err();
                let cause = crate::speech::load(&p.workspace, "test").unwrap_err();
                assert_eq!(error, format!("new/1: {cause}"));
                fs::write(&path, &json).unwrap();
                assert_eq!(run(&|_| {}).unwrap()["checked"], 1);
            }
        }
    }

    #[test]
    fn legacy_verdict_requires_the_same_projected_words_at_publication() {
        use crate::text::pron_dict::{self, Entry};
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, "test").unwrap();
        let block = project.block_mut("new").unwrap();
        block.text = format!(r#"{TEXT} <say-as interpret-as="characters">ZX</say-as>"#);
        block.takes[0].text = block.text.clone();
        block.takes[0].spoken_text = None;
        let key = keys_checked(&p, &project).unwrap()["new"].clone();
        project.block_mut("new").unwrap().takes[0].key = key.clone();
        crate::speech::save(&p.workspace, "test", &project).unwrap();
        let review = |find: &str| {
            let edit = |_: Value| {
                pron_dict::save_global(&p.repo_root, &[Entry {
                    id: "letter".into(), find: find.into(), say: "зебра".into(), ..Default::default()
                }]).unwrap();
            };
            review_ready(&p, "test", Some(&["new".into()]), &edit, &KEY_CACHE,
                ReviewBatch { recognise: Some(listen), ..Default::default() })
        };
        assert_eq!(review("Z").unwrap_err(), "new: block changed during check");
        assert_eq!(keys_checked(&p, &project).unwrap()["new"], key);
        assert_eq!(crate::speech::load(&p.workspace, "test").unwrap(), project);
        pron_dict::save_global(&p.repo_root, &[]).unwrap();
        assert_eq!(review("Absent").unwrap()["checked"], 1);
    }

    #[test]
    fn unsupported_review_language_is_reported_before_any_digest_read() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        crate::speech::edit(&p.workspace, "test", |project| {
            project.block_mut("new").unwrap().takes[0].spoken_lang = Some("de".into());
        }).unwrap();
        let ids = ["good".into(), "new".into()];
        batch_tests::QC_CAPTURES.set(0);
        let error = review_ready(&p, "test", Some(&ids), &|_| panic!("unexpected progress"), &KEY_CACHE,
            ReviewBatch { recognise: Some(listen), ..Default::default() }).unwrap_err();
        assert!(error.contains("de"), "{error}");
        assert_eq!(batch_tests::QC_CAPTURES.get(), 0);
    }

    #[test]
    fn replaced_first_take_after_recognition_does_not_discard_later_verdicts() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, "test").unwrap();
        let path = takes_dir(&p, "test").join("good.wav");
        let before = take_audio(&path).unwrap();
        let replaced = std::cell::Cell::new(false);
        let progress = |_: Value| {
            if !replaced.replace(true) {
                crate::audio::wavio::write_mono_f32(&path, &vec![0.1; SR as usize], SR).unwrap();
                fs::File::options().write(true).open(&path).unwrap().set_modified(before.modified.unwrap()).unwrap();
                assert!(take_audio(&path).unwrap() == before);
            }
        };
        let ids = ["good".into(), "new".into()];
        let error = review_ready(&p, "test", Some(&ids), &progress, &KEY_CACHE,
            ReviewBatch { recognise: Some(listen), ..Default::default() }).unwrap_err();
        assert!(error.contains("good/1:") && error.contains("audio changed during check"), "{error}");
        let mut saved = crate::speech::load(&p.workspace, "test").unwrap();
        assert_eq!(saved.block_mut("good").unwrap(), project.block_mut("good").unwrap());
        assert_eq!(saved.block_mut("new").unwrap().takes[0].qc.as_ref().unwrap().heard, HEARD);
    }

    #[test]
    fn a_failed_portion_cannot_carry_an_obsolete_selection_into_recognition() {
        for deselect in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let p = fixture(root.path());
            let mut project = crate::speech::load(&p.workspace, "test").unwrap();
            let first = &mut project.block_mut("good").unwrap().takes[0];
            first.cut = None;
            first.duration = crate::app::recognition::BATCH_SECONDS as f64 + 1.0;
            crate::speech::save(&p.workspace, "test", &project).unwrap();
            let revision = crate::app::project_revision_at(&p.workspace.join("test")).unwrap();
            let mut batch = ReviewBatch::default();
            if deselect {
                project.block_mut("new").unwrap().active = None;
                batch.recognise = Some(|file| {
                    assert!(file.ends_with("good.wav"), "deselected take reached recognition");
                    Err("first recognition failed".into())
                });
            } else {
                batch.recognise = Some(|file| {
                    if file.ends_with("good.wav") { Err("first recognition failed".into()) } else { listen(file) }
                });
            }
            let progress = |event: Value| {
                if event["pct"] == 0 {
                    fs::write(crate::speech::project_path(&p.workspace, "test"), serde_json::to_vec(&project).unwrap()).unwrap();
                    assert_eq!(crate::app::project_revision_at(&p.workspace.join("test")).unwrap(), revision);
                }
            };
            let ids = ["good".into(), "new".into()];
            let error = review_ready(&p, "test", Some(&ids), &progress, &KeyLru::default(), batch).unwrap_err();
            let mut saved = crate::speech::load(&p.workspace, "test").unwrap();
            if deselect {
                assert_eq!(error, "new: block changed during check");
                assert_eq!(saved, project);
            } else {
                assert_eq!(error, "good/1: first recognition failed");
                assert_eq!(saved.block_mut("new").unwrap().takes[0].qc.as_ref().unwrap().heard, HEARD);
            }
        }
    }

    #[test]
    fn queued_review_checks_the_digest_selected_before_the_first_portion() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, "test").unwrap();
        let first = &mut project.block_mut("good").unwrap().takes[0];
        first.cut = None;
        first.duration = crate::app::recognition::BATCH_SECONDS as f64 + 1.0;
        crate::speech::save(&p.workspace, "test", &project).unwrap();
        let path = takes_dir(&p, "test").join("new.wav");
        let before = take_audio(&path).unwrap();
        let replaced = std::cell::Cell::new(false);
        let progress = |event: Value| {
            assert_eq!(event["stage"], "speech_qc");
            if !replaced.replace(true) {
                crate::audio::wavio::write_mono_f32(&path, &vec![0.1; SR as usize], SR).unwrap();
                fs::File::options().write(true).open(&path).unwrap().set_modified(before.modified.unwrap()).unwrap();
                assert!(take_audio(&path).unwrap() == before);
            }
        };
        let batch = ReviewBatch {
            recognise: Some(|file| {
                assert!(file.ends_with("good.wav"), "replacement must not reach recognition");
                listen(file)
            }),
            ..Default::default()
        };
        let ids = ["good".into(), "new".into()];
        let error = review_ready(&p, "test", Some(&ids), &progress, &KEY_CACHE, batch).unwrap_err();
        assert!(replaced.get());
        assert!(error.contains("new/1:") && error.contains("audio changed during check"), "{error}");
        let mut saved = crate::speech::load(&p.workspace, "test").unwrap();
        assert_eq!(saved.block_mut("new").unwrap(), project.block_mut("new").unwrap());
        assert_eq!(saved.block_mut("good").unwrap().takes[0].qc.as_ref().unwrap().heard, HEARD);
    }

    #[test]
    fn queued_checks_report_size_and_range_before_attempting_digest_reads() {
        for rendered in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let p = fixture(root.path());
            let mut project = crate::speech::load(&p.workspace, "test").unwrap();
            project.settings.qc.asr_check = false;
            project.settings.qc.takes = 1;
            project.settings.qc.heuristics = vec!["clipping".into()];
            // Storage tolerates rounding at the end of a cut, but QC cannot decode beyond the take.
            project.block_mut("good").unwrap().takes[0].cut = Some([0.1, 1.01]);
            crate::speech::save(&p.workspace, "test", &project).unwrap();
            let dir = takes_dir(&p, "test");
            let range = dir.join("good.wav");
            let size = dir.join("modified.wav");
            #[cfg(windows)]
            let _locks = [&range, &size].map(|path| {
                use std::os::windows::fs::OpenOptionsExt;
                fs::File::options().read(true).share_mode(0).open(path).unwrap()
            });
            let mut made = BTreeMap::from([("good".into(), vec![1]), ("modified".into(), vec![1]), ("new".into(), vec![1])]);
            batch_tests::QC_CAPTURES.set(0);
            let result = if rendered {
                check_rendered(&p, "test", &mut made, &|_| {})
            } else {
                check_takes(&p, "test", &made, false, &|_| {})
            };
            assert_eq!(result.unwrap_err(), format!(
                "good/1: {}: invalid check range [0.1, 1.01)\nmodified/1: {}: empty or modified take",
                range.display(), size.display()
            ));
            assert_eq!(batch_tests::QC_CAPTURES.get(), 2, "only the valid take is captured and prepared");
            let mut saved = crate::speech::load(&p.workspace, "test").unwrap();
            assert!(saved.block_mut("new").unwrap().takes[0].qc.is_some());
        }
    }

    #[test]
    fn removed_audio_after_preparation_keeps_the_io_error_and_the_next_verdict() {
        for rendered in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let p = fixture(root.path());
            let mut project = crate::speech::load(&p.workspace, "test").unwrap();
            project.settings.qc.asr_check = false;
            project.settings.qc.takes = 1;
            project.settings.qc.heuristics = vec!["clipping".into()];
            crate::speech::save(&p.workspace, "test", &project).unwrap();
            let path = takes_dir(&p, "test").join("good.wav");
            let progress = |event: Value| {
                if event["pct"] == 0 {
                    fs::remove_file(&path).unwrap();
                }
            };
            let mut made = BTreeMap::from([("good".into(), vec![1]), ("new".into(), vec![1])]);
            let result = if rendered {
                check_rendered(&p, "test", &mut made, &progress)
            } else {
                check_takes(&p, "test", &made, false, &progress)
            };
            let cause = fs::metadata(&path).unwrap_err();
            assert_eq!(cause.kind(), std::io::ErrorKind::NotFound);
            assert_eq!(result.unwrap_err(), format!("good/1: {cause}"));
            let mut saved = crate::speech::load(&p.workspace, "test").unwrap();
            assert_eq!(saved.block_mut("good").unwrap(), project.block_mut("good").unwrap());
            assert!(saved.block_mut("new").unwrap().takes[0].qc.is_some());
        }
    }

    #[test]
    fn queued_measured_take_cannot_rank_replacement_audio() {
        for rendered in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let p = fixture(root.path());
            let mut project = crate::speech::load(&p.workspace, "test").unwrap();
            project.settings.qc.asr_check = false;
            project.settings.qc.takes = 1;
            project.settings.qc.heuristics = vec!["clipping".into()];
            let first = &mut project.block_mut("good").unwrap().takes[0];
            first.cut = None;
            first.duration = crate::app::recognition::BATCH_SECONDS as f64 + 1.0;
            let queued = project.block_mut("new").unwrap();
            queued.takes.push(Take { n: 2, ..queued.takes[0].clone() });
            crate::speech::save(&p.workspace, "test", &project).unwrap();
            let path = takes_dir(&p, "test").join("new.wav");
            let before = take_audio(&path).unwrap();
            let replaced = std::cell::Cell::new(false);
            let progress = |event: Value| {
                assert_eq!(event["stage"], "speech_qc");
                if !replaced.replace(true) {
                    crate::audio::wavio::write_mono_f32(&path, &vec![0.1; SR as usize], SR).unwrap();
                    fs::File::options().write(true).open(&path).unwrap().set_modified(before.modified.unwrap()).unwrap();
                    assert!(take_audio(&path).unwrap() == before);
                }
            };
            let mut made = BTreeMap::from([("good".into(), vec![1]), ("new".into(), vec![2])]);
            let result = if rendered {
                check_rendered(&p, "test", &mut made, &progress)
            } else {
                check_takes(&p, "test", &made, false, &progress)
            };
            let error = result.unwrap_err();
            assert!(replaced.get());
            assert!(error.contains("new/2:") && error.contains("audio changed during check"), "{error}");
            let mut saved = crate::speech::load(&p.workspace, "test").unwrap();
            assert_eq!(saved.block_mut("new").unwrap(), project.block_mut("new").unwrap());
            assert_ne!(saved.block_mut("good").unwrap(), project.block_mut("good").unwrap());
        }
    }

    #[cfg(windows)]
    #[test]
    fn locked_review_source_does_not_prevent_other_verdicts() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, "test").unwrap();
        let path = takes_dir(&p, "test").join("good.wav");
        let _locked = fs::File::options().read(true).share_mode(0).open(&path).unwrap();
        assert!(fs::metadata(&path).unwrap().is_file());
        assert!(fs::File::open(&path).is_err());
        let ids = ["good".into(), "new".into()];
        let error = review_ready(&p, "test", Some(&ids), &|_| {}, &KEY_CACHE,
            ReviewBatch { recognise: Some(listen), ..Default::default() }).unwrap_err();
        assert!(error.starts_with("good/1:"), "{error}");
        let mut saved = crate::speech::load(&p.workspace, "test").unwrap();
        assert_eq!(saved.block_mut("good").unwrap(), project.block_mut("good").unwrap());
        assert_eq!(saved.block_mut("new").unwrap().takes[0].qc.as_ref().unwrap().heard, HEARD);
    }

    #[test]
    fn indexed_review_preserves_pending_and_failed_selection_rules() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, "test").unwrap();
        let error = project.block_mut("other").unwrap().error.clone();
        project.block_mut("new").unwrap().error = error.clone();
        project.block_mut("good").unwrap().takes[0].pending_recording = Some("pending".into());
        let approved = project.block_mut("approved").unwrap();
        approved.error = error;
        approved.takes[0].qc = None;
        crate::speech::save(&p.workspace, "test", &project).unwrap();
        let ids = ["good", "new", "other", "approved", "bad", "old"].map(String::from);
        let keys = keys_checked(&p, &project).unwrap();
        let mut expected: Vec<_> = project.blocks().filter_map(|b| {
            let key = &keys[&b.id];
            let take = voiced(b, sp::status_for(&project, b, key), key)?;
            (ids.contains(&b.id) && !stale(take, key)).then_some(b.id.clone())
        }).collect();
        expected.sort();
        assert_eq!(expected, ["approved", "bad", "other"]);
        let result = review_ready(&p, "test", Some(&ids), &|_| {}, &KEY_CACHE,
            ReviewBatch { recognise: Some(listen), ..Default::default() }).unwrap();
        assert_eq!(result, json!({"checked":expected.len(),"failed":expected}));
    }

    #[test]
    fn review_rejects_same_size_audio_replaced_after_listening_even_with_the_same_timestamp() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let project = crate::speech::load(&p.workspace, "test").unwrap();
        let path = takes_dir(&p, "test").join("new.wav");
        let before = take_audio(&path).unwrap();
        let replace = |event: Value| {
            assert_eq!(event["stage"], "speech_qc");
            crate::audio::wavio::write_mono_f32(&path, &vec![0.1; SR as usize], SR).unwrap();
            fs::File::options().write(true).open(&path).unwrap().set_modified(before.modified.unwrap()).unwrap();
            assert!(take_audio(&path).unwrap() == before);
        };
        let error = review_ready(&p, "test", Some(&["new".into()]), &replace, &KEY_CACHE,
            ReviewBatch { recognise: Some(listen), ..Default::default() }).unwrap_err();
        assert!(error.contains("audio changed during check"), "{error}");
        assert_eq!(crate::speech::load(&p.workspace, "test").unwrap(), project);
    }

    #[test]
    fn review_uses_one_dictionary_and_refreshes_moved_drama_sources_and_voices() {
        use crate::text::pron_dict::{self, Entry};
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let mut project = sp::from_marked_text("Book", "# One\nFirst.\n\nOther.\n# Two\ncot\n\nTail.", "N");
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        project.settings.voice = Some("Anna".into());
        project.settings.auto_stress = false;
        project.settings.continuation = true;
        let target = project.chapters[1].blocks[0].id.clone();
        let source = &mut project.chapters[0].blocks[0];
        source.active = Some(1);
        source.takes.push(Take { n: 1, file: "one.wav".into(), ..Default::default() });
        let rule = |say: &str| Entry {
            id: "word".into(), kind: "regex".into(), find: "^cot$".into(), say: say.into(), voice: "Anna".into(),
            ..Default::default()
        };
        let ids = std::collections::HashSet::from([target.as_str()]);
        let key = |project: &SpeechProject| {
            let direct = keys_checked(&p, project).unwrap();
            let snapshot = CheckSnapshot::new(&p, project, Some(&ids), CheckScope::Review, "test", &KEY_CACHE, None).unwrap();
            let entry = snapshot.get(&target).unwrap();
            assert_eq!(entry.key, direct[&target]);
            assert_eq!(entry.key, block_key(&p, project, entry.block).unwrap());
            assert_eq!(project.chapters[entry.position.chapter].blocks[entry.position.row].id, target);
            entry.key.clone()
        };
        pron_dict::save_global(&p.repo_root, &[rule("cat")]).unwrap();
        let first = key(&project);
        let snapshot = CheckSnapshot::new(&p, &project, Some(&ids), CheckScope::Review, "test", &KEY_CACHE, None).unwrap();
        pron_dict::save_global(&p.repo_root, &[rule("dog")]).unwrap();
        assert_eq!(snapshot.get(&target).unwrap().key, first);
        let next = key(&project);
        assert_ne!(first, next);
        let moved = project.chapters[1].blocks.remove(0);
        project.chapters[0].blocks.insert(1, moved);
        let continued = key(&project);
        assert_ne!(continued, next);
        project.chapters[0].blocks[0].hidden = true;
        assert_eq!(key(&project), next);
        project.block_mut(&target).unwrap().text = " cot".into();
        let edited = key(&project);
        assert_ne!(edited, next);
        project.block_mut(&target).unwrap().voice = Some("Other".into());
        assert_ne!(key(&project), edited);
        project.block_mut(&target).unwrap().voice = None;
        project.block_mut(&target).unwrap().text = "cot".into();
        pron_dict::save_global(&p.repo_root, &[rule("(тихо)")]).unwrap();
        let quiet = CheckSnapshot::new(&p, &project, Some(&ids), CheckScope::Review, "test", &KEY_CACHE, None).unwrap();
        assert!(quiet.get(&target).is_none());
        fs::write(pron_dict::global_path(&p.repo_root), "{").unwrap();
        let error = keys_checked(&p, &project).unwrap_err();
        assert_eq!(review_ready(&p, "test", Some(&[target]), &|_| {}, &KEY_CACHE, ReviewBatch::default()).unwrap_err(), error);
    }

    #[test]
    fn only_requested_current_audio_is_rechecked_at_current_strictness() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let load = || crate::speech::load(&p.workspace, "test").unwrap();
        let run = |ids: Option<&[String]>| review_ready(&p, "test", ids, &|_| {}, &KEY_CACHE,
            ReviewBatch { recognise: Some(listen), ..Default::default() }).unwrap();
        let mut expected = load();
        assert_eq!(run(Some(&[])), json!({"checked":0,"failed":[]}));
        assert_eq!(load(), expected);
        assert_eq!(run(None), json!({"checked":1,"failed":["new"]}));
        let current = load();
        *expected.block_mut("new").unwrap() = current.chapters[0].blocks[2].clone();
        assert_eq!(current, expected);
        assert_eq!(run(None), json!({"checked":0,"failed":[]}));
        let mut ids: Vec<_> = expected.blocks().map(|b| b.id.clone()).collect();
        ids.extend(["good".into(), "unknown".into()]);
        assert_eq!(run(Some(&ids)), json!({"checked":5,"failed":["approved","bad","good","new","other"]}));
        let strict = load();
        for b in strict.blocks().filter(|b| matches!(b.id.as_str(), "approved" | "bad" | "good" | "new" | "other")) {
            let old = expected.block_mut(&b.id).unwrap();
            let qc = b.takes[0].qc.as_ref().unwrap();
            assert!(!qc.ok() && !qc.passed && qc.text_checked);
            assert_eq!(qc.heard, HEARD);
            old.takes[0].qc = Some(qc.clone());
            if !matches!(b.id.as_str(), "approved" | "other") {
                old.error = Some(sp::BlockError { key: old.takes[0].key.clone(), text: check_error(qc) });
            }
        }
        assert_eq!(strict, expected);
        expected.settings.qc.strictness = "lenient".into();
        crate::speech::save(&p.workspace, "test", &expected).unwrap();
        assert_eq!(run(Some(&ids)), json!({"checked":5,"failed":[]}));
        let lenient = load();
        for id in ["approved", "bad", "good", "new", "other"] {
            let b = expected.block_mut(id).unwrap();
            b.takes[0].qc.as_mut().unwrap().passed = true;
            if id != "other" {
                b.error = None;
            }
        }
        assert_eq!(lenient, expected);
    }
}

#[cfg(test)]
mod ab_model_tests {
    use super::*;
    use super::render_snapshot_tests::RENDER;
    use std::fs;

    const A: &str = r#"{"tts":"q8_0","tts_backend":"cpu"}"#;
    const B: &str = r#"{"tts":"q6_k","tts_backend":"cpu"}"#;

    fn compare(conflict: bool, second: impl FnOnce(&SpeechPaths, &str) -> String + 'static) {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: root.path().into(), workspace: root.path().join("ws"),
            voices_dir: root.path().join("voices"), models_root: root.path().join("models"),
        };
        for quant in ["q8_0", "q6_k"] {
            let dir = p.models_root.join(format!("higgs-{quant}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("{quant}.gguf")), b"marker").unwrap();
        }
        fs::write(p.models_root.join("active.json"), A).unwrap();
        let pid = sp::new_id();
        let mut project = sp::from_text("Book", "Hello.", "N");
        project.settings.engine = crate::engines::supertonic::ENGINE.into();
        project.settings.one_voice = false;
        project.settings.voice = Some("Original".into());
        let block = &mut project.chapters[0].blocks[0];
        let id = block.id.clone();
        let dir = takes_dir(&p, &pid);
        let original = dir.join("original.flac");
        write_flac(&[0.1; 4800], &original).unwrap();
        let bytes = fs::read(&original).unwrap();
        block.takes.push(Take {
            n: 7, file: "original.flac".into(), engine: "higgs:q8_0".into(),
            key: "previous".into(), text: block.text.clone(), ..Default::default()
        });
        block.active = Some(7);
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let sides = [
            sp::AbSide { engine: "higgs".into(), voice: Some("First".into()), ..Default::default() },
            sp::AbSide { engine: "higgs".into(), ..Default::default() },
        ];
        let keys = sides.each_ref().map(|side| {
            let mut probe = project.chapters[0].blocks[0].clone();
            probe.active = None;
            probe.engine = Some(side.engine.clone());
            probe.voice = side.voice.clone();
            block_key(&p, &project, &probe).unwrap()
        });
        let paths = p.clone();
        let book = pid.clone();
        RENDER.set(Some(Box::new(move |snapshot, n| {
            assert_eq!(n, 8);
            assert_eq!(snapshot.tag(), "higgs:q8_0");
            RENDER.set(Some(Box::new(move |snapshot, n| {
                assert_eq!(n, 9);
                assert_eq!(snapshot.tag(), "higgs:q8_0");
                let engine = second(&paths, &book);
                Ok((vec![0.3; 4800], Value::Null, Take { n, engine, ..Default::default() }))
            })));
            Ok((vec![0.2; 4800], Value::Null, Take { n, engine: snapshot.tag(), ..Default::default() }))
        })));
        let result = ab_takes(&p, &pid, &id, &sides, &|_| {});
        assert!(RENDER.take().is_none());
        let saved = crate::speech::load(&p.workspace, &pid).unwrap();
        let block = &saved.chapters[0].blocks[0];
        assert_eq!(block.active, Some(7));
        assert_eq!(block.takes[0], project.chapters[0].blocks[0].takes[0]);
        assert_eq!(fs::read(original).unwrap(), bytes);
        if conflict {
            assert!(result.is_err(), "{result:?}");
            assert!(!dir.join(format!("{id}-9.flac")).exists());
            assert_eq!(block.takes.len(), 2);
        } else {
            assert_eq!(result.unwrap(), json!({"takes":[8,9]}));
            assert_eq!(block.takes.len(), 3);
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), block.takes.len());
        for (take, key) in block.takes[1..].iter().zip(keys) {
            assert_eq!(take.key, key);
            assert_eq!(take.source, "ab");
            assert_eq!(take.engine, "higgs:q8_0");
            assert!(fs::read(dir.join(&take.file)).unwrap().starts_with(b"fLaC"));
        }
    }

    #[test]
    fn comparison_attempt_uses_the_overridden_voices_predecessor_and_one_dictionary() {
        use crate::text::pron_dict::{self, Entry};
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: root.path().into(), workspace: root.path().join("ws"),
            voices_dir: root.path().join("voices"), models_root: root.path().join("models"),
        };
        let model = p.models_root.join("higgs-q8_0");
        fs::create_dir_all(&model).unwrap();
        fs::write(model.join("q8_0.gguf"), b"marker").unwrap();
        fs::write(p.models_root.join("active.json"), A).unwrap();
        let mut book = sp::from_lines("Book", "First.\nSecond.\ncat", "N");
        book.settings.one_voice = false;
        book.settings.auto_stress = false;
        book.settings.continuation = true;
        book.settings.voice = Some("Original".into());
        let blocks = &mut book.chapters[0].blocks;
        blocks[0].voice = Some("Other".into());
        for (i, block) in blocks[..2].iter_mut().enumerate() {
            block.takes.push(Take { n: 1, file: format!("{i}.wav"), duration: 1.0, ..Default::default() });
            block.active = Some(1);
        }
        let before = &book.chapters[0].blocks[2];
        let original = block_key(&p, &book, before).unwrap();
        let side = sp::AbSide { engine: "higgs".into(), voice: Some("Other".into()), ..Default::default() };
        let mut overridden = book.clone();
        overridden.chapters[0].blocks[2].voice = side.voice.clone();
        let expected = keys_checked(&p, &overridden).unwrap()[&before.id].clone();
        let (probe, mut batch) = comparison_side(&p, &book, before, &original, &side).unwrap();
        assert_eq!(batch.sources[before.id.as_str()].1.file, "0.wav");
        pron_dict::save_global(&p.repo_root, &[Entry {
            id: "cat".into(), find: "cat".into(), say: "kitten".into(), ..Default::default()
        }]).unwrap();
        let (key, snapshot) = batch.attempt_key(&probe);
        assert_eq!(snapshot.unwrap().unwrap().tag(), "higgs:q8_0");
        assert_eq!(key, expected);
        assert_ne!(keys_checked(&p, &overridden).unwrap()[&before.id], expected);
        assert!(comparison_side(&p, &book, before, &original, &side).is_err());
    }

    #[test]
    fn rejects_aba_tag() {
        compare(true, |p, _| {
            let settings = p.models_root.join("active.json");
            fs::write(&settings, B).unwrap();
            let tag = tts_host::RenderSnapshot::capture(&p.models_root, "higgs", None).unwrap().unwrap().tag();
            assert_eq!(tag, "higgs:q6_k");
            fs::write(settings, A).unwrap();
            tag
        });
    }

    #[test]
    fn rejects_missing_weights() {
        compare(true, |p, _| {
            fs::remove_file(p.models_root.join("higgs-q8_0/q8_0.gguf")).unwrap();
            "higgs:q8_0".into()
        });
    }

    #[test]
    fn rejects_voice_change() {
        compare(true, |p, pid| {
            crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
                fresh.chapters[0].blocks[0].voice = Some("Changed".into());
                Ok(())
            }).unwrap();
            "higgs:q8_0".into()
        });
    }

    #[test]
    fn keeps_both_sides() {
        compare(false, |_, _| "higgs:q8_0".into());
    }
}

#[cfg(test)]
mod review_approval_tests {
    use super::*;

    #[test]
    fn comparison_and_checked_result_cannot_follow_another_attempt() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: root.path().into(), workspace: root.path().join("ws"),
            voices_dir: root.path().join("voices"), models_root: root.path().join("models"),
        };
        let pid = sp::new_id();
        let mut project = sp::from_text("Book", "Text.", "N");
        let key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        let block = &mut project.chapters[0].blocks[0];
        for n in [1, 2] {
            block.takes.push(Take {
                n, key: key.clone(), text: block.text.clone(), file: format!("{n}.flac"), duration: 1.0,
                qc: Some(crate::audio::qc::Check { text_checked: true, passed: false, ..Default::default() }),
                ..Default::default()
            });
        }
        block.active = Some(1);
        block.review = "approved".into();
        block.approved_take = Some(1);
        block.approved_take_inferred = true;
        let before = block.clone();
        let side = sp::AbSide { engine: "higgs".into(), ..Default::default() };
        let (probe, _) = comparison_side(&p, &project, &before, &key, &side).unwrap();
        assert!(same_selection(&probe, &before));
        assert_eq!(probe.pinned, None);
        let mut changed = project.clone();
        changed.chapters[0].blocks[0].approved_take_inferred = false;
        assert!(comparison_side(&p, &changed, &before, &key, &side).is_err());
        changed.chapters[0].blocks[0].active = Some(2);
        assert!(comparison_side(&p, &changed, &before, &key, &side).is_err());
        crate::speech::save(&p.workspace, &pid, &changed).unwrap();
        let ids = [before.id.clone()];
        mark_checked_for(&p, &pid, &ids, &ids, Some(&project)).unwrap();
        let current = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_eq!(current.chapters[0].blocks[0], changed.chapters[0].blocks[0]);
        mark_checked_for(&p, &pid, &ids, &ids, Some(&changed)).unwrap();
        let current = crate::speech::load(&p.workspace, &pid).unwrap();
        let block = &current.chapters[0].blocks[0];
        assert_eq!((block.active, sp::approved_number(block), block.pinned), (Some(2), Some(1), None));
        assert_eq!(sp::status_for(&current, block, &key), "failed");
        assert_eq!(quality(&p, &current)["worst"][0]["take"], 2);
    }
}

/// What would go wrong voicing the project, found before voicing it: block by block, an `error` stops the block from
/// being voiced as written, a `warn` voices it but not all of it as the text says.
pub fn lint(p: &SpeechPaths, project: &SpeechProject) -> Vec<Value> {
    let silent = match output_silence(p, project) {
        Ok(silent) => silent,
        Err(error) => return vec![json!({ "block": "", "level": "error", "kind": "dictionary", "detail": error })],
    };
    let entries = dictionary(p, project);
    let library = crate::voices::list(&p.voices_dir).0;
    let mut out = Vec::new();
    let mut issue = |block: &str, level: &str, kind: &str, detail: Value| out.push(json!({ "block": block, "level": level, "kind": kind, "detail": detail }));
    for b in project.blocks().filter(|b| !b.hidden) {
        if crate::speech::text::visible(&b.text).trim().is_empty() {
            issue(&b.id, "error", "empty", Value::Null);
            continue;
        }
        if silent.contains(&b.id) || sp::active_approved(b) {
            continue;
        }
        let engine_id = project.engine_of(b);
        let Some(engine) = crate::engines::get(engine_id) else {
            issue(&b.id, "error", "engine", json!(engine_id));
            continue;
        };
        if let Some(why) = &engine.unavailable {
            issue(&b.id, "error", "engine_unavailable", json!({ "engine": engine.name, "why": why }));
        }
        let lang = crate::text::prep::block_lang(&b.text, project.lang_of(b));
        if !lang.is_empty() && !engine.languages.is_empty() && !engine.languages.contains(&lang.as_str()) {
            issue(&b.id, "error", "language", json!({ "engine": engine.name, "lang": lang }));
        }
        let voice = project.voice_of(b);
        let preset = voice.as_deref().is_some_and(|v| engine.presets.iter().any(|x| x.id == v));
        match voice.as_deref().filter(|_| !preset) {
            None if engine.needs_voice => issue(&b.id, "error", "no_voice", json!({ "engine": engine.name })),
            Some(v) if engine.clone != "none" => match library.iter().find(|x| x.name == v) {
                None => issue(&b.id, "error", "voice_missing", json!({ "voice": v })),
                Some(x) if engine.ref_text_required && x.transcript.as_deref().is_none_or(|t| t.trim().is_empty()) => issue(&b.id, "error", "ref_text", json!({ "engine": engine.name, "voice": v })),
                _ => {}
            },
            _ => {}
        }
        for (problem, markup) in crate::speech::text::markup_problems(&b.text) {
            issue(&b.id, "warn", "markup", json!({ "problem": problem, "text": markup }));
        }
        if !b.direction.trim().is_empty() && !engine.direction {
            issue(&b.id, "warn", "direction_ignored", json!({ "engine": engine.name }));
        }
        let prepared = match preparation::prepare(&b.text, &prep_opts(p, project, project.lang_of(b), engine_id, voice.as_deref(), &entries, false)) {
            Ok(x) => x,
            Err(e) => {
                issue(&b.id, "error", "prepare", json!(e));
                continue;
            }
        };
        if !prepared.ignored.unknown_tags.is_empty() {
            issue(&b.id, "warn", "tags_ignored", json!({ "engine": engine.name, "tags": prepared.ignored.unknown_tags }));
        }
        if prepared.ignored.stress || prepared.ignored.phonemes || prepared.ignored.accent {
            issue(&b.id, "warn", "marks_ignored", json!({ "engine": engine.name, "stress": prepared.ignored.stress, "phonemes": prepared.ignored.phonemes, "accent": prepared.ignored.accent }));
        }
        if !prepared.unknown.is_empty() {
            issue(&b.id, "warn", "unread", json!(prepared.unknown));
        }
        if !prepared.broken.is_empty() {
            issue(&b.id, "error", "dictionary", json!(prepared.broken.iter().map(|(rule, why)| json!({ "rule": rule, "why": why })).collect::<Vec<_>>()));
        }
    }
    out
}
