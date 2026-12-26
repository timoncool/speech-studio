use super::{
    jobs, joined, json, paths, refuse, safe_file, shown, sp, speech_jobs,
    AppState, AxPath, IntoResponse, Json, Path, Response, SpeechPaths, SpeechProject, State, StatusCode, Value,
};

/// POST /projects/{pid}/blocks/{bid}/ref (multipart: file, text?, whole?, keep?) — свой реф реплики: звук в `refs/`
/// проекта (WAV 24 кГц моно), его текст (пустой — распознаётся), «весь клип в контекст»; `keep` оставляет саму запись
/// дублем блока: её текст становится текстом блока, а переозвученная фраза встаёт поверх записи.
pub async fn own_ref(State(st): State<AppState>, AxPath((pid, bid)): AxPath<(String, String)>, mut multipart: axum::extract::Multipart) -> Response {
    if !sp::is_pid(&pid) || !sp::is_pid(&bid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", format!("{pid}/{bid}"));
    }
    let p = paths(&st);
    // extraction and recognition take a while and the editor stays writable: the block and key a kept recording is for
    // are snapshotted before the body is read, so an autosave during a slow upload cannot become the baseline the kept
    // recording then overwrites
    let expected = {
        let project = match crate::speech::load(&p.workspace, &pid) {
            Ok(project) => project,
            Err(e) => return refuse(StatusCode::NOT_FOUND, "no_project", e),
        };
        let found = project.blocks().find(|b| b.id == bid).cloned();
        match found {
            Some(found) => {
                let key = speech_jobs::key_for_text(&p, &project, &found, &found.text);
                Some((found, key))
            }
            None => return refuse(StatusCode::BAD_REQUEST, "bad_ref", t!("speech-no-block", id = bid)),
        }
    };
    let (mut bytes, mut name, mut text, mut whole, mut keep) = (Vec::new(), String::new(), String::new(), false, false);
    while let Ok(Some(field)) = multipart.next_field().await {
        match field.name().unwrap_or("") {
            "file" => {
                name = field.file_name().unwrap_or("ref.wav").to_string();
                match field.bytes().await {
                    Ok(b) => bytes = b.to_vec(),
                    Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
                }
            }
            "text" => text = field.text().await.unwrap_or_default(),
            "whole" => whole = matches!(field.text().await.unwrap_or_default().as_str(), "1" | "true"),
            "keep" => keep = matches!(field.text().await.unwrap_or_default().as_str(), "1" | "true"),
            _ => {}
        }
    }
    if bytes.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "no_file", t!("speech-own-ref-no-file"));
    }
    let (p_after, pid_after, bid_after) = (p.clone(), pid.clone(), bid.clone());
    let imported = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Imported, String> {
        let project = crate::speech::load(&p.workspace, &pid)?;
        let refs = p.workspace.join(&pid).join("refs");
        std::fs::create_dir_all(&refs).map_err(|e| format!("{}: {e}", refs.display()))?;
        let ext = Path::new(&name).extension().and_then(|e| e.to_str()).unwrap_or("wav").to_ascii_lowercase();
        let raw = refs.join(format!(".upload-{bid}.{ext}"));
        std::fs::write(&raw, &bytes).map_err(|e| format!("{}: {e}", raw.display()))?;
        let file = format!("{bid}-{}.wav", &blake3::hash(&bytes).to_hex()[..8]);
        let wav = refs.join(&file);
        let made = crate::audio::media::extract_audio(&raw, &wav, crate::speech::jobs::SR, 1);
        let _ = std::fs::remove_file(&raw);
        made?;
        let text = if text.trim().is_empty() { crate::app::recognition::transcribe(&p.repo_root, &p.models_root, &wav, &project.settings.lang, &name)?.text } else { text.trim().to_string() };
        let samples = if keep { Some(crate::audio::wavio::read_mono_f32(&wav)?) } else { None };
        Ok(Imported { file, text, samples, expected: expected.filter(|_| keep) })
    }))
    .await);
    let imported = match imported {
        Ok(Ok(imported)) => imported,
        Ok(Err(e)) if e.starts_with(crate::app::PROJECT_CHANGED) => return refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
        Ok(Err(e)) => return refuse(StatusCode::BAD_REQUEST, "bad_ref", e),
        Err(r) => return r,
    };
    if keep {
        let Imported { file, text, samples, expected } = imported;
        let Some((samples, sr)) = samples else {
            return refuse(StatusCode::BAD_REQUEST, "bad_ref", t!("speech-own-ref-no-file"));
        };
        let Some((expected, expected_key)) = expected else {
            return refuse(StatusCode::BAD_REQUEST, "bad_ref", t!("speech-no-block", id = bid_after));
        };
        // the mandatory recognition check runs in the global job worker, not beside an upload that can outwait it
        let (p2, pid2, bid2) = (p_after.clone(), pid_after.clone(), bid_after.clone());
        let job: jobs::JobFn = Box::new(move |_progress| {
            let (n, before, kept_key) = keep_recording(&p2, &pid2, &bid2, &file, &text, whole, &samples, sr, &expected, &expected_key)?;
            if let Err(e) = speech_jobs::check_takes(&p2, &pid2, &std::collections::BTreeMap::from([(bid2.clone(), vec![n])]), true, &|_| {}) {
                if let Err(undo) = undo_keep_recording(&p2, &pid2, &bid2, n, &before, &text, &file, whole) {
                    return Err(format!("{e}; the kept recording could not be undone: {undo}"));
                }
                return Err(e);
            }
            // a script or voice edit made while the audio was checked makes the verdict no verdict on this recording:
            // the import is rolled back, while undo_keep_recording keeps the newer edit itself
            let stale = match crate::speech::load(&p2.workspace, &pid2) {
                Err(e) => return Err(e),
                Ok(project) => match project.blocks().find(|b| b.id == bid2) {
                    None => true,
                    Some(block) => {
                        let current_key = speech_jobs::keys(&p2, &project).remove(&bid2).unwrap_or_default();
                        block.text != text || current_key != kept_key
                    }
                },
            };
            if stale {
                let e = t!("speech-recording-edited");
                if let Err(undo) = undo_keep_recording(&p2, &pid2, &bid2, n, &before, &text, &file, whole) {
                    return Err(format!("{e}; the kept recording could not be undone: {undo}"));
                }
                return Err(e);
            }
            Ok(json!({ "kept": n }))
        });
        let (job_id, rx) = match st.jobs.enqueue_awaitable(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid_after)), job).await {
            Ok(v) => v,
            Err(e) => return crate::app::enqueue_error(e),
        };
        match rx.await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) if e.starts_with(crate::app::PROJECT_CHANGED) => return refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
            Ok(Err(e)) => return refuse(StatusCode::BAD_REQUEST, "bad_ref", e),
            Err(_) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal", format!("the keep job {job_id} was lost")),
        }
        let (p4, pid4) = (p_after.clone(), pid_after.clone());
        let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
            let project = crate::speech::load(&p4.workspace, &pid4)?;
            Ok(shown(&p4, &project))
        }))
        .await);
        return match res {
            Ok(Ok(body)) => Json(body).into_response(),
            Ok(Err(e)) => refuse(StatusCode::NOT_FOUND, "no_project", e),
            Err(r) => r,
        };
    }
    let (p3, pid3, bid3, file3, text3) = (p_after.clone(), pid_after.clone(), bid_after.clone(), imported.file.clone(), imported.text.clone());
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
        crate::speech::edit(&p3.workspace, &pid3, |project| put_own_ref(project, &bid3, sp::OwnRef { file: file3.clone(), text: text3.clone(), whole }))??;
        let project = crate::speech::load(&p3.workspace, &pid3)?;
        Ok(shown(&p3, &project))
    }))
    .await);
    match res {
        Ok(Ok(body)) => Json(body).into_response(),
        Ok(Err(e)) if e.starts_with(crate::app::PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "bad_ref", e),
        Err(r) => r,
    }
}

/// A clip reference put on its block inside the project's writer lock: a block deleted while the clip uploaded is an
/// error, not a silent no-op answering success.
fn put_own_ref(project: &mut SpeechProject, bid: &str, reference: sp::OwnRef) -> Result<(), String> {
    let mut found = false;
    for c in project.chapters.iter_mut() {
        for b in c.blocks.iter_mut().filter(|b| b.id == bid) {
            found = true;
            b.own_ref = Some(reference.clone());
        }
    }
    if !found {
        return Err(t!("speech-no-block", id = bid.to_string()));
    }
    Ok(())
}

/// What the slow part of a clip upload left: the clip in `refs/` and its text; with `keep`, also the samples and the block
/// and key from before the import, checked under the commit lock.
struct Imported {
    file: String,
    text: String,
    samples: Option<(Vec<f32>, u32)>,
    expected: Option<(sp::Block, String)>,
}

/// The imported recording kept as the block's own take: the recording's text becomes the block's text and the file is
/// written as the take whose key names that text, made active unless the block is pinned. `expected` and `expected_key`
/// are the block and its key from before the import: a block edited or voiced meanwhile is refused instead of overwritten.
fn keep_recording(p: &SpeechPaths, pid: &str, bid: &str, file: &str, text: &str, whole: bool, samples: &[f32], sr: u32, expected: &sp::Block, expected_key: &str) -> Result<(u32, sp::Block, String), String> {
    crate::speech::edit(&p.workspace, pid, |project| -> Result<(u32, sp::Block, String), String> {
        let found = project.blocks().find(|b| b.id == bid).cloned().ok_or_else(|| t!("speech-no-block", id = bid.to_string()))?;
        let current_key = speech_jobs::keys(p, project).remove(bid).unwrap_or_default();
        if found.text != expected.text || found.active != expected.active || current_key != expected_key {
            return Err(t!("speech-recording-edited"));
        }
        let before = found.clone();
        if sp::says_nothing(text) {
            return Err(t!("speech-recording-no-text"));
        }
        let (voice_name, engine_name) = (project.voice_of(&found).unwrap_or_default(), project.engine_of(&found).to_string());
        let reference = sp::OwnRef { file: file.to_string(), text: text.to_string(), whole };
        let mut probe = found.clone();
        probe.text = text.to_string();
        probe.own_ref = Some(reference.clone());
        let key = speech_jobs::key_for_text(p, project, &probe, text);
        let n = found.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
        let name = format!("{bid}-{n}.flac");
        let path = speech_jobs::takes_dir(p, pid).join(&name);
        speech_jobs::write_flac(samples, &path)?;
        let (fit_lead, fit_over) = speech_jobs::kept_fit(project, &found, samples.len() as f64 / sr as f64);
        let mut take = sp::Take::default();
        take.n = n;
        take.file = name;
        take.duration = samples.len() as f64 / sr as f64;
        take.key = key.clone();
        take.source = "own".into();
        take.created = sp::now();
        take.text = text.to_string();
        take.direction = found.direction.clone();
        take.voice = voice_name;
        take.engine = engine_name;
        take.bytes = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
        take.fit_lead = fit_lead;
        take.fit_over = fit_over;
        take.native_speed = 1.0;
        let block = project.block_mut(bid).ok_or_else(|| t!("speech-no-block", id = bid.to_string()))?;
        block.text = text.to_string();
        block.own_ref = Some(reference);
        block.review.clear();
        block.takes.push(take);
        if block.pinned.is_none() {
            block.active = Some(n);
        }
        Ok((n, before, key))
    })?
}

/// Undo a kept recording whose mandatory check could not run: the block takes back the text, reference, takes and active
/// take it had, and the take's file goes with it, so an unchecked recording never stands as the block's sound. A script,
/// reference, selection or approval edited after the import is newer than the snapshot and stays.
fn undo_keep_recording(p: &SpeechPaths, pid: &str, bid: &str, n: u32, before: &sp::Block, text: &str, ref_file: &str, whole: bool) -> Result<(), String> {
    let take_file = format!("{bid}-{n}.flac");
    crate::speech::edit(&p.workspace, pid, |project| -> Result<(), String> {
        let (block_exists, ours, number_in_use) = match project.blocks().find(|b| b.id == bid) {
            None => (false, false, false),
            Some(block) => {
                let current = block.takes.iter().find(|t| t.n == n);
                let ours = current.is_some_and(|t| t.file == take_file && t.text == text && t.source == "own");
                (true, ours, current.is_some())
            }
        };
        // a take that appeared after the imported one was removed is not the recording being undone, even when it
        // received the same number and filename: neither its project entry nor its sound is touched
        if block_exists && number_in_use && !ours {
            return Ok(());
        }
        // the file goes with the project edit inside the same writer lock: after the lock is released another take may
        // be given this number and this filename again
        match std::fs::remove_file(speech_jobs::takes_dir(p, pid).join(&take_file)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
        if !block_exists {
            return Err(t!("speech-no-block", id = bid.to_string()));
        }
        if !ours {
            return Ok(());
        }
        let block = project.block_mut(bid).ok_or_else(|| t!("speech-no-block", id = bid.to_string()))?;
        // undo is field by field: a new approval or rejection is a newer judgement and stays, but it must not keep the
        // imported script and reference in the block after the imported take they belonged to is gone
        let text_untouched = block.text == text;
        let ref_untouched = block.own_ref.as_ref().is_some_and(|r| r.file == ref_file && r.text == text && r.whole == whole);
        let review_untouched = block.review.is_empty();
        block.takes.retain(|t| t.n != n);
        if block.pinned == Some(n) {
            block.pinned = None;
        }
        if text_untouched {
            block.text = before.text.clone();
        }
        if ref_untouched {
            block.own_ref = before.own_ref.clone();
        }
        if review_untouched {
            block.review = before.review.clone();
        }
        if text_untouched && ref_untouched {
            block.error = before.error.clone();
        }
        if block.active == Some(n) {
            let restored = before.active.filter(|old| block.takes.iter().any(|t| t.n == *old));
            let last = block.takes.iter().map(|t| t.n).max();
            block.active = restored.or(last);
        }
        Ok(())
    })?
}

/// A take as the window plays it: its voice effect, the clip's gain and fades over the kept part (`cut`, seconds), and
/// with `level` (target LUFS, peak ceiling, dual mono — a project's loudness preset) the kept part brought to the
/// loudness its exported file will have.
fn take_as_played(samples: Vec<f32>, sr: u32, fx: Option<&str>, mix: &sp::Mix, cut: Option<[f64; 2]>, level: Option<(f64, f64, bool)>) -> Result<Vec<f32>, String> {
    let mut done = match fx {
        Some(fx) => crate::voices::fx::apply(&samples, sr, fx)?,
        None => samples,
    };
    // the fades lie where the project's clip starts and ends in the file, so the window keeps seeking by the cut
    let [a, z] = cut.unwrap_or([0.0, f64::INFINITY]);
    let from = ((a * sr as f64) as usize).min(done.len());
    let to = ((z * sr as f64) as usize).clamp(from, done.len());
    mix.apply(&mut done[from..to], sr);
    if let Some((target, peak, dual_mono)) = level {
        // a take of silence has no loudness to bring anywhere: it plays as it is
        if let Err(e) = crate::audio::loudness::level(&mut done[from..to], sr, target, peak, dual_mono) {
            tracing::debug!("a take is played unlevelled: {e}");
        }
    }
    Ok(done)
}

#[cfg(test)]
mod take_tests {
    use super::*;

    fn quiet_speech(sr: u32) -> Vec<f32> {
        (0..sr as usize * 3)
            .map(|i| {
                let t = i as f32 / sr as f32;
                let env = if (t * 3.0) as u32 % 2 == 0 { 1.0 } else { 0.15 };
                0.02 * env * ((t * 220.0 * std::f32::consts::TAU).sin() * 0.6 + (t * 1330.0 * std::f32::consts::TAU).sin() * 0.3)
            })
            .collect()
    }

    /// A quiet take plays in the window as loud as the project's preset makes its export, and the model's own samples
    /// are what plays when no preset is asked for.
    #[test]
    fn a_quiet_take_plays_at_the_loudness_of_its_export() {
        let sr = 24_000;
        let raw = quiet_speech(sr);
        let flat = sp::Mix { gain_db: 0.0, fade_in: 0.0, fade_out: 0.0 };
        let before = crate::audio::loudness::integrated_lufs(&raw, sr).unwrap();
        assert!(before < -30.0, "the take is quiet: {before}");
        let as_is = take_as_played(raw.clone(), sr, None, &flat, None, None).unwrap();
        assert_eq!(as_is, raw);
        let (target, peak, _) = crate::speech::jobs::loudness("video").unwrap();
        let played = take_as_played(raw.clone(), sr, None, &flat, None, Some((target, peak, true))).unwrap();
        let mut exported = raw;
        crate::audio::loudness::level(&mut exported, sr, target, peak, true).unwrap();
        assert_eq!(played, exported, "the window plays what the export writes");
        let after = crate::audio::loudness::integrated_lufs(&played, sr).unwrap();
        assert!(after > before + 15.0, "{before} -> {after}");
    }

    /// Silence has nothing to level and plays as it is instead of failing the player.
    #[test]
    fn a_silent_take_plays_as_it_is() {
        let flat = sp::Mix { gain_db: 0.0, fade_in: 0.0, fade_out: 0.0 };
        let played = take_as_played(vec![0.0; 24_000], 24_000, None, &flat, None, Some((-14.0, -1.0, true))).unwrap();
        assert!(played.iter().all(|v| *v == 0.0));
    }

    /// A clip whose block disappeared while it uploaded does not become a silent successful no-op.
    #[test]
    fn a_reference_for_a_deleted_block_is_refused() {
        let mut project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        let bid = project.chapters[0].blocks[0].id.clone();
        project.chapters[0].blocks.clear();
        let reference = sp::OwnRef { file: "ref.wav".into(), text: "Текст.".into(), whole: false };
        let e = put_own_ref(&mut project, &bid, reference).unwrap_err();
        assert_eq!(e, t!("speech-no-block", id = bid));
    }

    fn recording_paths(root: &Path) -> SpeechPaths {
        SpeechPaths { repo_root: root.into(), workspace: root.join("ws"), voices_dir: root.join("voices"), models_root: root.join("models") }
    }

    fn expected_block(p: &SpeechPaths, pid: &str, bid: &str) -> (sp::Block, String) {
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap().clone();
        (block, speech_jobs::keys(p, &project).remove(bid).unwrap_or_default())
    }

    /// A recording kept as a block's take is written, keyed for the text it carries, and made active.
    #[test]
    fn a_kept_recording_becomes_the_blocks_ready_take() {
        let root = tempfile::tempdir().unwrap();
        let p = recording_paths(root.path());
        let pid = "pid";
        let mut project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        project.chapters[0].blocks[0].direction = "whisper".into();
        project.chapters[0].blocks[0].review = "approved".into();
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let sr = 24_000;
        let samples = quiet_speech(sr);
        let text = "Новый текст записи.";
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let n = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, sr, &expected, &expected_key).unwrap().0;
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        let take = block.takes.iter().find(|t| t.n == n).unwrap();
        assert_eq!((block.text.as_str(), block.active), (text, Some(n)));
        assert_eq!((take.source.as_str(), take.text.as_str(), take.direction.as_str()), ("own", text, "whisper"));
        assert!(block.review.is_empty(), "new words and new sound are not approved");
        assert_eq!(take.key, speech_jobs::keys(&p, &project)[&bid], "the take is not stale");
        assert!(speech_jobs::takes_dir(&p, pid).join(&take.file).is_file());
    }

    /// A kept recording whose mandatory check could not run is taken back with its file.
    #[test]
    fn a_kept_recording_whose_check_cannot_run_is_undone() {
        let root = tempfile::tempdir().unwrap();
        let p = recording_paths(root.path());
        let pid = "pid";
        let mut project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        project.chapters[0].blocks[0].review = "approved".into();
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let before = project.blocks().find(|b| b.id == bid).unwrap().clone();
        let sr = 24_000;
        let samples = quiet_speech(sr);
        let text = "Новый текст записи.";
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let n = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, sr, &expected, &expected_key).unwrap().0;
        let file = format!("{bid}-{n}.flac");
        assert!(speech_jobs::takes_dir(&p, pid).join(&file).exists());
        undo_keep_recording(&p, pid, &bid, n, &before, text, "rec.wav", false).unwrap();
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert_eq!((block.text.as_str(), block.active, block.review.as_str()), (before.text.as_str(), before.active, "approved"));
        assert_eq!(block.own_ref, before.own_ref);
        assert!(block.takes.iter().all(|t| t.n != n));
        assert!(!speech_jobs::takes_dir(&p, pid).join(&file).exists());
    }

    /// A review changed while the import was checked is newer and stays, but it does not pin the imported script and
    /// reference in place: once the imported take is removed, the block takes back the text and reference they came with.
    #[test]
    fn undoing_a_kept_recording_restores_its_script_even_when_review_changed() {
        let root = tempfile::tempdir().unwrap();
        let p = recording_paths(root.path());
        let pid = "pid";
        let mut project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        project.chapters[0].blocks[0].review = "approved".into();
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let before = project.blocks().find(|b| b.id == bid).unwrap().clone();
        let samples = quiet_speech(24_000);
        let text = "Новый текст записи.";
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let n = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, 24_000, &expected, &expected_key).unwrap().0;
        crate::speech::edit(&p.workspace, pid, |project| {
            project.block_mut(&bid).unwrap().review = "fix".into();
        })
        .unwrap();
        undo_keep_recording(&p, pid, &bid, n, &before, text, "rec.wav", false).unwrap();
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert_eq!(block.text, before.text, "the imported script goes with the removed take");
        assert_eq!(block.own_ref, before.own_ref, "the imported reference goes with it");
        assert_eq!(block.review, "fix", "the newer review is not overwritten");
        assert!(block.takes.iter().all(|t| t.n != n));
    }

    /// A block deleted while its kept recording was checked is a failed import too: the undo cannot restore the block,
    /// but it still removes the imported take instead of leaving an orphaned file.
    #[test]
    fn undoing_a_kept_recording_of_a_deleted_block_removes_its_file() {
        let root = tempfile::tempdir().unwrap();
        let p = recording_paths(root.path());
        let pid = "pid";
        let project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let before = project.blocks().find(|b| b.id == bid).unwrap().clone();
        let samples = quiet_speech(24_000);
        let text = "Новый текст записи.";
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let n = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, 24_000, &expected, &expected_key).unwrap().0;
        let file = format!("{bid}-{n}.flac");
        crate::speech::edit(&p.workspace, pid, |project| {
            project.chapters[0].blocks.retain(|b| b.id != bid);
        })
        .unwrap();
        let e = undo_keep_recording(&p, pid, &bid, n, &before, text, "rec.wav", false).unwrap_err();
        assert_eq!(e, t!("speech-no-block", id = bid.clone()));
        assert!(!speech_jobs::takes_dir(&p, pid).join(&file).exists());
    }

    /// A take that reused the number after the imported recording was removed is a newer take, not the recording being
    /// undone: undoing the failed import touches neither its project entry nor its file.
    #[test]
    fn undoing_a_kept_recording_leaves_a_reusing_take_and_its_file() {
        let root = tempfile::tempdir().unwrap();
        let p = recording_paths(root.path());
        let pid = "pid";
        let project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let before = project.blocks().find(|b| b.id == bid).unwrap().clone();
        let samples = quiet_speech(24_000);
        let text = "Новый текст записи.";
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let n = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, 24_000, &expected, &expected_key).unwrap().0;
        let file = format!("{bid}-{n}.flac");
        crate::speech::edit(&p.workspace, pid, |project| {
            let block = project.block_mut(&bid).unwrap();
            block.takes.clear();
            block.takes.push(sp::Take { n, file: file.clone(), source: "ab".into(), duration: 1.0, ..Default::default() });
            block.active = Some(n);
        })
        .unwrap();
        std::fs::write(speech_jobs::takes_dir(&p, pid).join(&file), b"newer take").unwrap();
        undo_keep_recording(&p, pid, &bid, n, &before, text, "rec.wav", false).unwrap();
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert!(block.takes.iter().any(|t| t.n == n && t.source == "ab"));
        assert_eq!(block.active, Some(n));
        assert_eq!(std::fs::read(speech_jobs::takes_dir(&p, pid).join(&file)).unwrap(), b"newer take");
    }

    /// A recording with no word the recogniser could read would leave the block silent: it is refused whole.
    #[test]
    fn a_recording_without_heard_words_is_not_kept() {
        let root = tempfile::tempdir().unwrap();
        let p = recording_paths(root.path());
        let pid = "pid";
        let project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let samples = quiet_speech(24_000);
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let e = keep_recording(&p, pid, &bid, "rec.wav", "", false, &samples, 24_000, &expected, &expected_key).unwrap_err();
        assert_eq!(e, t!("speech-recording-no-text"));
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert_eq!((block.text.as_str(), block.takes.len()), ("Старый текст.", 0));
    }
}

pub async fn take_file(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>, req: axum::http::Request<axum::body::Body>) -> Response {
    if !sp::is_pid(&pid) || !safe_file(&file) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", file);
    }
    let path = st.workspace.join(&pid).join("takes").join(&file);
    if !path.is_file() {
        return refuse(StatusCode::NOT_FOUND, "no_file", file);
    }
    let fx = q.get("fx").filter(|f| !f.is_empty()).cloned();
    if let Some(fx) = fx.as_ref().filter(|fx| !crate::voices::fx::KINDS.contains(&fx.as_str())) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", format!("fx {fx}"));
    }
    let number = |key: &str| -> Result<Option<f64>, String> {
        q.get(key).filter(|v| !v.is_empty()).map(|v| v.parse::<f64>().map_err(|_| format!("{key} {v}"))).transpose()
    };
    let parsed = (|| -> Result<(sp::Mix, Option<[f64; 2]>), String> {
        let mix = sp::Mix { gain_db: number("gain")?.unwrap_or(0.0), fade_in: number("fin")?.unwrap_or(0.0), fade_out: number("fout")?.unwrap_or(0.0) };
        let cut = match (number("a")?, number("z")?) {
            (Some(a), Some(z)) if z > a => Some([a, z]),
            (None, None) => None,
            _ => return Err("a and z come together, a before z".into()),
        };
        Ok((mix, cut))
    })();
    let (mix, cut) = match parsed {
        Ok(found) => found,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
    };
    if !sp::Mix::GAIN_DB.contains(&mix.gain_db) || mix.fade_in < 0.0 || mix.fade_out < 0.0 {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", format!("gain {} fades {} {}", mix.gain_db, mix.fade_in, mix.fade_out));
    }
    // `level`: the project's loudness preset, so a take sounds in the window as loud as its exported file will; the
    // take's own file stays as the model made it
    let level = match q.get("level").filter(|l| !l.is_empty()) {
        None => None,
        Some(preset) => match crate::speech::jobs::loudness(preset) {
            Some((target, peak, _)) => Some((target, peak, preset != "acx")),
            None => return refuse(StatusCode::BAD_REQUEST, "bad_request", format!("level {preset}")),
        },
    };
    if fx.is_none() && mix.is_flat() && level.is_none() {
        return crate::app::serve_file_range(&path, req, None).await;
    }
    let rendered = joined(
        tokio::task::spawn_blocking(move || -> Result<std::path::PathBuf, String> {
            let dir = path.parent().unwrap_or(Path::new(".")).join(".fx");
            let recipe = match level {
                Some(level) => format!("{fx:?} {mix:?} {cut:?} {level:?}"),
                None => format!("{fx:?} {mix:?} {cut:?}"),
            };
            let out = dir.join(format!("{file}.{}.wav", &blake3::hash(recipe.as_bytes()).to_hex()[..16]));
            let fresh = |o: &Path| std::fs::metadata(o).and_then(|m| m.modified()).ok() >= std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            if out.is_file() && fresh(&out) {
                return Ok(out);
            }
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let tmp = tempfile::Builder::new().prefix("take-fx-").tempdir().map_err(|e| e.to_string())?;
            let wav = tmp.path().join("take.wav");
            crate::audio::media::extract_audio(&path, &wav, crate::speech::jobs::SR, 1)?;
            let (samples, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
            let done = take_as_played(samples, sr, fx.as_deref(), &mix, cut, level)?;
            let part = out.with_extension("wav.part");
            crate::audio::wavio::write_mono_f32(&part, &done, sr)?;
            std::fs::rename(&part, &out).map_err(|e| format!("{}: {e}", out.display()))?;
            Ok(out)
        })
        .await,
    );
    match rendered {
        Ok(Ok(out)) => crate::app::serve_file_range(&out, req, None).await,
        Ok(Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "fx_failed", e),
        Err(r) => r,
    }
}

/// Peaks per second of a take's waveform for the track editor.
const PEAKS_PER_SECOND: u32 = 25;

pub async fn take_peaks(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>) -> Response {
    if !sp::is_pid(&pid) || !safe_file(&file) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", file);
    }
    peaks_of(st.workspace.join(&pid).join("takes").join(&file)).await
}

/// GET /projects/{pid}/media/{file}/peaks — a track clip's sound as the track editor draws it, as a take's.
pub async fn media_peaks(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>) -> Response {
    if !sp::is_pid(&pid) || !safe_file(&file) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", file);
    }
    peaks_of(crate::speech::tracks::media_dir(&st.workspace, &pid).join(&file)).await
}

/// GET /projects/{pid}/media/{file} — a track clip's sound file, to listen to.
pub async fn media_file(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>, req: axum::http::Request<axum::body::Body>) -> Response {
    if !sp::is_pid(&pid) || !safe_file(&file) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", file);
    }
    let path = crate::speech::tracks::media_dir(&st.workspace, &pid).join(&file);
    if !path.is_file() {
        return refuse(StatusCode::NOT_FOUND, "no_file", file);
    }
    crate::app::serve_file_range(&path, req, None).await
}

/// A sound's waveform as `PEAKS_PER_SECOND` peaks a second (the loudest sample of each slice, 0..1, not scaled, so
/// sounds compare), kept beside it in `.fx`.
async fn peaks_of(path: std::path::PathBuf) -> Response {
    if !path.is_file() {
        return refuse(StatusCode::NOT_FOUND, "no_file", path.display().to_string());
    }
    let made = joined(
        tokio::task::spawn_blocking(move || -> Result<Value, String> {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let out = path.parent().unwrap_or(Path::new(".")).join(".fx").join(format!("{name}.peaks.json"));
            let fresh = std::fs::metadata(&out).and_then(|m| m.modified()).ok() >= std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            if out.is_file() && fresh {
                let text = std::fs::read_to_string(&out).map_err(|e| format!("{}: {e}", out.display()))?;
                return serde_json::from_str(&text).map_err(|e| format!("{}: {e}", out.display()));
            }
            let tmp = tempfile::Builder::new().prefix("peaks-").tempdir().map_err(|e| e.to_string())?;
            let wav = tmp.path().join("sound.wav");
            crate::audio::media::extract_audio(&path, &wav, crate::speech::jobs::SR, 1)?;
            let (samples, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
            let slice = (sr / PEAKS_PER_SECOND).max(1) as usize;
            let peaks: Vec<f32> = samples.chunks(slice).map(|c| (c.iter().fold(0.0f32, |m, v| m.max(v.abs())).min(1.0) * 1000.0).round() / 1000.0).collect();
            let body = json!({ "secs": samples.len() as f64 / sr as f64, "per_second": PEAKS_PER_SECOND, "peaks": peaks });
            std::fs::create_dir_all(out.parent().unwrap_or(Path::new("."))).map_err(|e| format!("{}: {e}", out.display()))?;
            std::fs::write(&out, body.to_string()).map_err(|e| format!("{}: {e}", out.display()))?;
            Ok(body)
        })
        .await,
    );
    match made {
        Ok(Ok(body)) => Json(body).into_response(),
        Ok(Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "peaks_failed", e),
        Err(r) => r,
    }
}
