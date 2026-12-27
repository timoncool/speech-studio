
fn comparison_side(p: &SpeechPaths, project: &SpeechProject, before: &Block, original_key: &str, side: &sp::AbSide) -> Result<Block, String> {
    let current = project.blocks().find(|b| b.id == before.id).ok_or_else(|| t!("speech-no-block", id = before.id.clone()))?;
    if !same_selection(current, before) || block_key(p, project, current)? != original_key {
        return Err(t!("speech-fragment-edited"));
    }
    let mut block = current.clone();
    block.engine = Some(side.engine.clone());
    if side.voice.is_some() {
        block.voice = side.voice.clone();
    }
    Ok(block)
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
        let mut b = comparison_side(p, &project, before, &original_key, side)?;
        let active = b.active.take();
        let (key, snapshot) = attempt_key(p, &project, &b)?;
        let snapshot = snapshot?;
        b.active = active;
        // the number seeds and caches the synthesis; the take it makes is numbered under the commit lock, where a
        // recording imported meanwhile is numbered too
        let attempt = last_attempt(&b, 1)?;
        let (samples, _, mut take) = match &snapshot {
            Some(selected) => synth_local(p, pid, &project, &b, attempt, &dictionary(p, &project), None, Some(selected)),
            None => synth_block(p, pid, &project, &b, attempt),
        }?;
        let n = crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
            let mut current = comparison_side(p, fresh, before, &original_key, side)?;
            if let Some(selected) = &snapshot {
                if fresh.voice_of(&current) != project.voice_of(&b) {
                    return Err(t!("render-model-changed"));
                }
                selected.verify(fresh.engine_of(&current), render_preset(fresh, &current), &take.engine)?;
            }
            current.active = None;
            if block_key(p, fresh, &current)? != key {
                return Err(t!("speech-fragment-edited"));
            }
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

#[derive(Default)]
struct ReviewBatch {
    made: BTreeMap<String, Vec<u32>>,
    sources: BTreeMap<String, TakeAudio>,
    #[cfg(test)]
    recognise: Option<fn(&Path) -> Result<crate::app::recognition::Heard, String>>,
}

/// The ready blocks' takes checked by recognition after the fact: those of `ids`, or every one not checked yet.
pub fn check_ready(p: &SpeechPaths, pid: &str, ids: Option<&[String]>, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    review_ready(p, pid, &project, ids, progress, ReviewBatch::default())
}

fn review_ready(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, ids: Option<&[String]>,
    progress: &dyn Fn(Value), mut batch: ReviewBatch,
) -> Result<Value, String> {
    if ids == Some(&[]) {
        return Ok(json!({ "checked": 0, "failed": [] }));
    }
    let silent = match ids {
        Some(ids) => silent_ids(p, project, ids)?,
        None => output_silence(p, project)?,
    };
    let keys = match ids {
        Some(ids) => selected_keys(p, project, &ids.iter().map(String::as_str).collect())?,
        None => keys_checked(p, project)?,
    };
    for b in project.blocks() {
        let Some(key) = keys.get(&b.id) else { continue };
        if silent.contains(&b.id) {
            continue;
        }
        let Some(take) = voiced(b, sp::status_for(project, b, key), key) else { continue };
        if stale(take, key) || (ids.is_none() && (sp::active_approved(b) || take.qc.as_ref().is_some_and(|c| c.text_checked))) {
            continue;
        }
        crate::jobs::check_cancelled()?;
        let path = takes_dir(p, pid).join(&take.file);
        let meta = match std::fs::metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        if !meta.is_file() || meta.len() == 0 || (take.bytes != 0 && meta.len() != take.bytes) {
            continue;
        }
        batch.sources.insert(b.id.clone(), TakeAudio { path, len: meta.len(), modified: meta.modified().ok() });
        batch.made.insert(b.id.clone(), vec![take.n]);
    }
    let (checked, failed) = run_checks(p, pid, project, &batch.made, &keys, true, progress, None, Some(&batch))?;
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
    fn only_requested_current_audio_is_rechecked_at_current_strictness() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture(root.path());
        let load = || crate::speech::load(&p.workspace, "test").unwrap();
        let run = |ids: Option<&[String]>| review_ready(&p, "test", &load(), ids, &|_| {},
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
        let probe = comparison_side(&p, &project, &before, &key, &side).unwrap();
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
