
fn comparison_side(p: &SpeechPaths, project: &SpeechProject, before: &Block, original_key: &str, side: &sp::AbSide) -> Result<(Block, String), String> {
    let current = project.blocks().find(|b| b.id == before.id).ok_or_else(|| t!("speech-no-block", id = before.id.clone()))?;
    if !same_selection(current, before) || block_key(p, project, current)? != original_key {
        return Err(t!("speech-fragment-edited"));
    }
    let mut block = current.clone();
    block.engine = Some(side.engine.clone());
    if side.voice.is_some() {
        block.voice = side.voice.clone();
    }
    block.active = None;
    let key = block_key(p, project, &block)?;
    block.active = current.active;
    Ok((block, key))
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
        let (b, key) = comparison_side(p, &project, before, &original_key, side)?;
        // the number seeds and caches the synthesis; the take it makes is numbered under the commit lock, where a
        // recording imported meanwhile is numbered too
        let attempt = b.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
        let (samples, _, mut take) = synth_block(p, pid, &project, &b, attempt)?;
        let n = crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
            if comparison_side(p, fresh, before, &original_key, side)?.1 != key {
                return Err(t!("speech-fragment-edited"));
            }
            let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
            let n = block.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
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
    let text = if qc.text_checked && !qc.passed {
        t!("speech-qc-failed", heard = qc.heard.clone())
    } else if qc.similar == Some(false) {
        t!("speech-qc-unlike", similarity = format!("{:.2}", qc.similarity.unwrap_or(0.0)))
    } else {
        t!("speech-qc-defects", list = crate::audio::qc::issue_names(&qc.issues))
    };
    block.error = Some(sp::BlockError { key: key.to_string(), text });
}

/// The ready blocks' takes checked by recognition after the fact: those of `ids`, or every one not checked yet.
pub fn check_ready(p: &SpeechPaths, pid: &str, ids: Option<&[String]>, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let silent = match ids {
        Some(ids) => silent_ids(p, &project, ids)?,
        None => output_silence(p, &project)?,
    };
    let keys = match ids {
        Some(ids) => selected_keys(p, &project, &ids.iter().map(String::as_str).collect())?,
        None => keys_checked(p, &project)?,
    };
    let made: BTreeMap<String, Vec<u32>> = project
        .blocks()
        .filter_map(|b| {
            let key = keys.get(&b.id)?;
            if silent.contains(&b.id) {
                return None;
            }
            let take = voiced(b, sp::status_for(&project, b, key), key)?;
            if stale(take, key) {
                return None;
            }
            let wanted = ids.is_some() || (!sp::active_approved(b) && !take.qc.as_ref().is_some_and(|c| c.text_checked));
            wanted.then(|| (b.id.clone(), vec![take.n]))
        })
        .collect();
    if made.is_empty() {
        return Ok(json!({ "checked": 0, "failed": [] }));
    }
    let failed = check_takes(p, pid, &made, true, progress)?;
    mark_checked_for(p, pid, &made.keys().cloned().collect::<Vec<_>>(), &failed, Some(&project))?;
    Ok(json!({ "checked": made.len(), "failed": failed }))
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
