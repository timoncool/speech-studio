
/// A take of block `id` by each side of a blind comparison: the engine and voice set on a copy of the block, the take
/// kept beside the others and the active one left as it was; the answer is the take of each side in order.
pub fn ab_takes(p: &SpeechPaths, pid: &str, id: &str, sides: &[sp::AbSide], progress: &dyn Fn(Value)) -> Result<Value, String> {
    if sides.len() != 2 {
        return Err(t!("speech-ab-two"));
    }
    let mut made = Vec::new();
    for (i, side) in sides.iter().enumerate() {
        if crate::engines::is_cloud(&side.engine) || crate::engines::get(&side.engine).is_none() {
            return Err(t!("speech-ab-engine", engine = side.engine.clone()));
        }
        if crate::jobs::current().is_some_and(|c| c.is_cancelled()) {
            return Err(crate::jobs::CANCELLED.to_string());
        }
        progress(json!({ "type": "progress", "stage": "speech_ab", "msg": t!("speech-ab-side", n = (i + 1) as i64), "pct": (i * 50) as i64 }));
        let mut project = crate::speech::load(&p.workspace, pid)?;
        let block = project.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        block.engine = Some(side.engine.clone());
        if side.voice.is_some() {
            block.voice = side.voice.clone();
        }
        let b = block.clone();
        let key = block_key(p, &project, &b)?;
        // the number seeds and caches the synthesis; the take it makes is numbered under the commit lock, where a
        // recording imported meanwhile is numbered too
        let attempt = b.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
        let (samples, _, mut take) = synth_block(p, pid, &project, &b, attempt)?;
        let n = crate::speech::edit(&p.workspace, pid, |fresh| -> Result<u32, String> {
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
        })??;
        made.push(n);
    }
    Ok(json!({ "takes": made }))
}

fn mark_checked(p: &SpeechPaths, pid: &str, checked: &[String], failed: &[String]) -> Result<(), String> {
    crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
        let ids = checked.iter().map(String::as_str).collect();
        let keys = selected_keys(p, fresh, &ids)?;
        let failed: std::collections::HashSet<_> = failed.iter().collect();
        for block in fresh.chapters.iter_mut().flat_map(|chapter| &mut chapter.blocks) {
            let Some(key) = keys.get(&block.id) else { continue };
            let Some(take) = block.active.and_then(|n| block.takes.iter().find(|t| t.n == n)) else { continue };
            if stale(take, key) {
                continue;
            }
            if !failed.contains(&block.id) {
                if block.error.as_ref().is_some_and(|e| &e.key == key) {
                    block.error = None;
                }
                continue;
            }
            let qc = take.qc.clone().unwrap_or_default();
            let text = if qc.text_checked && !qc.passed {
                t!("speech-qc-failed", heard = qc.heard.clone())
            } else if qc.similar == Some(false) {
                t!("speech-qc-unlike", similarity = format!("{:.2}", qc.similarity.unwrap_or(0.0)))
            } else {
                t!("speech-qc-defects", list = crate::audio::qc::issue_names(&qc.issues))
            };
            block.error = Some(sp::BlockError { key: key.clone(), text });
        }
        Ok(())
    })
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
            let wanted = ids.is_some() || !take.qc.as_ref().is_some_and(|c| c.text_checked);
            wanted.then(|| (b.id.clone(), vec![take.n]))
        })
        .collect();
    if made.is_empty() {
        return Ok(json!({ "checked": 0, "failed": [] }));
    }
    let failed = check_takes(p, pid, &made, true, progress)?;
    mark_checked(p, pid, &made.keys().cloned().collect::<Vec<_>>(), &failed)?;
    Ok(json!({ "checked": made.len(), "failed": failed }))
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
        if silent.contains(&b.id) || approved_take(b) {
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
