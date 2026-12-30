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
    let (expected, lang, revision) = {
        let (project, revision) = match crate::speech::storage::recording_snapshot(&p.workspace, &pid) {
            Ok(project) => project,
            Err(e) => return refuse(StatusCode::NOT_FOUND, "no_project", e),
        };
        match recording_snapshot(&p, &project, &bid) {
            Some((target, lang)) => (target, lang, revision),
            None => return refuse(StatusCode::BAD_REQUEST, "bad_ref", t!("speech-no-block", id = bid)),
        }
    };
    let (mut bytes, mut name, mut text, mut whole, mut keep) = (Vec::new(), String::new(), String::new(), false, false);
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
        };
        match field.name().unwrap_or("") {
            "file" => {
                name = field.file_name().unwrap_or("ref.wav").to_string();
                match field.bytes().await {
                    Ok(b) => bytes = b.to_vec(),
                    Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
                }
            }
            key @ ("text" | "whole" | "keep") => {
                let key = key.to_owned();
                let value = match field.text().await {
                    Ok(value) => value,
                    Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
                };
                let enabled = matches!(value.as_str(), "1" | "true");
                match key.as_str() {
                    "whole" => whole = enabled,
                    "keep" => keep = enabled,
                    _ => text = value,
                }
            }
            _ => {}
        }
    }
    if bytes.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "no_file", t!("speech-own-ref-no-file"));
    }
    let (p_after, pid_after) = (p.clone(), pid.clone());
    let imported = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Imported, String> {
        crate::speech::storage::require_revision(&p.workspace, &pid, revision)?;
        let imported = import_recording(&p, &pid, expected, &bytes, &name, &text, keep, &lang, |wav, language| {
            crate::app::recognition::transcribe(&p.repo_root, &p.models_root, wav, language, &name).map(|heard| heard.text)
        })?;
        if imported.revision != revision {
            return Err(format!("{}: {}", crate::app::PROJECT_CHANGED, t!("speech-recording-edited")));
        }
        Ok(imported)
    }))
    .await);
    let imported = match imported {
        Ok(Ok(imported)) => imported,
        Ok(Err(e)) if e.starts_with(crate::app::PROJECT_CHANGED) => return refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
        Ok(Err(e)) => return refuse(StatusCode::BAD_REQUEST, "bad_ref", e),
        Err(r) => return r,
    };
    if keep {
        let (p2, pid2) = (p_after.clone(), pid_after.clone());
        let (reply, committed) = tokio::sync::oneshot::channel();
        let job: jobs::JobFn = Box::new(move |_progress| {
            let n = imported.keep(&p2, &pid2, whole, |kept| {
                let saved = crate::app::RequestContext::with_exact_revision(revision + 1, || {
                    speech_jobs::check_recording(&p2, &pid2, &kept.pending, &kept.take, #[cfg(test)] None)
                })?;
                if reply.send(shown(&p2, &pid2, &saved)).is_err() {
                    eprintln!("recording committed after upload client disconnected");
                }
                Ok(())
            })?;
            Ok(json!({ "kept": n }))
        });
        let (job_id, rx) = match st.jobs.enqueue_awaitable(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid_after)), job).await {
            Ok(v) => v,
            Err(e) => return crate::app::enqueue_error(e),
        };
        let outcome = rx.await;
        if let Ok(body) = committed.await {
            return Json(body).into_response();
        }
        match outcome {
            Ok(Err(e)) if e.starts_with(crate::app::PROJECT_CHANGED) => return refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
            Ok(Err(e)) => return refuse(StatusCode::BAD_REQUEST, "bad_ref", e),
            Ok(Ok(_)) | Err(_) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal", format!("the keep job {job_id} was lost")),
        }
    }
    let (p3, pid3) = (p_after, pid_after);
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
        let project = crate::app::RequestContext::with_exact_revision(revision, || imported.reference(&p3, &pid3, whole))?;
        Ok(shown(&p3, &pid3, &project))
    }))
    .await);
    match res {
        Ok(Ok(body)) => Json(body).into_response(),
        Ok(Err(e)) if e == t!("speech-recording-edited") => refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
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
    revision: u64,
    work: tempfile::TempDir,
    file: String,
    text: String,
    samples: Option<(Vec<f32>, u32)>,
    expected: (sp::Block, String),
}

fn recording_snapshot(p: &SpeechPaths, project: &SpeechProject, bid: &str) -> Option<((sp::Block, String), String)> {
    let found = project.blocks().find(|b| b.id == bid)?;
    let key = speech_jobs::key_for_text(p, project, found, &found.text);
    Some(((found.clone(), key), speech_jobs::take_language(project, found)))
}

fn import_recording(
    p: &SpeechPaths, pid: &str, expected: (sp::Block, String), bytes: &[u8], name: &str,
    transcript: &str, keep: bool, lang: &str, transcribe: impl FnOnce(&Path, &str) -> Result<String, String>,
) -> Result<Imported, String> {
    let revision = crate::app::project_revision_at(&p.workspace.join(pid))?;
    let refs = p.workspace.join(pid).join("refs");
    std::fs::create_dir_all(&refs).map_err(|e| format!("{}: {e}", refs.display()))?;
    let work = tempfile::Builder::new().prefix(".upload-").tempdir_in(&refs).map_err(|e| e.to_string())?;
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("wav");
    if ext.is_empty() || ext.len() > 16 || !ext.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return Err(format!("invalid audio extension: {ext}"));
    }
    let raw = work.path().join(format!(".upload-{}.{ext}", sp::new_id()));
    use std::io::Write;
    std::fs::File::create_new(&raw).and_then(|mut f| f.write_all(bytes)).map_err(|e| format!("{}: {e}", raw.display()))?;
    let input = crate::voices::RenderInput::checked_audio(&raw, &crate::speech::storage::sha256(bytes))?;
    let wav = work.path().join("decoded.wav");
    crate::audio::media::extract_audio(&raw, &wav, speech_jobs::SR, 1)?;
    input.verify(&raw)?;
    let decoded = crate::voices::RenderInput::open_project_audio(&wav)?;
    let digest = recording_digest(&wav)?;
    let (samples, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
    if sr != speech_jobs::SR || samples.is_empty() || samples.iter().any(|s| !s.is_finite()) {
        return Err("invalid decoded recording".into());
    }
    let text = if transcript.trim().is_empty() { transcribe(&wav, lang)? } else { transcript.trim().to_string() };
    if keep && (sp::says_nothing(&text) || samples.iter().all(|s| *s == 0.0)) {
        return Err(t!("speech-recording-no-text"));
    }
    decoded.verify(&wav)?;
    let file = format!("{digest}.wav");
    Ok(Imported { revision, work, file, text, samples: keep.then_some((samples, sr)), expected })
}

fn recording_target(p: &SpeechPaths, project: &SpeechProject, expected: &sp::Block, key: &str) -> Result<sp::Block, String> {
    let found = project.blocks().find(|b| b.id == expected.id).ok_or_else(|| t!("speech-no-block", id = expected.id.clone()))?;
    if !speech_jobs::same_selection(found, expected) || found.start != expected.start || found.end != expected.end
        || key.starts_with("!dictionary-error") || speech_jobs::key_for_text(p, project, found, &found.text) != key
    {
        return Err(t!("speech-recording-edited"));
    }
    Ok(found.clone())
}

impl Imported {
    fn publish(&self, p: &SpeechPaths, pid: &str, created: &mut Option<std::path::PathBuf>) -> Result<crate::voices::RenderInput, String> {
        let dst = p.workspace.join(pid).join("refs").join(&self.file);
        if self.work.path().parent() != dst.parent() {
            return Err(t!("speech-recording-edited"));
        }
        let staged = self.work.path().join("decoded.wav");
        let digest = self.file.trim_end_matches(".wav");
        crate::speech::storage::publish_recording(&staged, &dst, digest, created)
    }

    fn reference(&self, p: &SpeechPaths, pid: &str, whole: bool) -> Result<SpeechProject, String> {
        if self.samples.is_some() {
            return Err(t!("speech-recording-edited"));
        }
        let mut created = None;
        let mut guard = None;
        let result = crate::speech::storage::edit_snapshot(&p.workspace, pid, |project| {
            let block = recording_target(p, project, &self.expected.0, &self.expected.1)?;
            guard = Some(self.publish(p, pid, &mut created)?);
            put_own_ref(project, &block.id, sp::OwnRef { file: self.file.clone(), text: self.text.clone(), whole })
        }).map(|(_, saved)| saved);
        drop(guard);
        self.finish(p, pid, created, result)
    }

    fn keep<T>(&self, p: &SpeechPaths, pid: &str, whole: bool, check: impl FnOnce(&KeptRecording) -> Result<T, String>) -> Result<u32, String> {
        let (samples, sr) = self.samples.as_ref().ok_or_else(|| t!("speech-own-ref-no-file"))?;
        let (expected, key) = &self.expected;
        let mut created = None;
        let mut guard = None;
        let result = crate::app::RequestContext::with_exact_revision(self.revision, || {
            keep_recording(p, pid, &expected.id, &self.file, &self.text, whole, samples, *sr, expected, key, || {
                crate::speech::storage::require_revision(&p.workspace, pid, self.revision)?;
                guard = Some(self.publish(p, pid, &mut created)?);
                Ok(())
            })
        }).and_then(|kept| {
            check(&kept).map(|_| kept.take.n).map_err(|e| {
                if let Err(undo) = undo_keep_recording(p, pid, &kept) {
                    return format!("{e}; the kept recording could not be undone: {undo}");
                }
                e
            })
        });
        drop(guard);
        self.finish(p, pid, created, result)
    }

    fn finish<T>(&self, p: &SpeechPaths, pid: &str, created: Option<std::path::PathBuf>, result: Result<T, String>) -> Result<T, String> {
        if let (Some(path), Err(_)) = (created, &result) {
            remove_unused(p, pid, &path, self.file.trim_end_matches(".wav"))?;
        }
        result
    }
}

fn remove_unused(p: &SpeechPaths, pid: &str, path: &Path, digest: &str) -> Result<(), String> {
    crate::speech::storage::remove_unused_recording(&p.workspace, pid, path, digest)
}

#[derive(Debug)]
struct KeptRecording {
    before: sp::Block,
    pending: sp::Block,
    take: sp::Take,
    digest: String,
}

fn recording_digest(path: &Path) -> Result<String, String> {
    crate::setup::sha256_file(path, &|| false)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .ok_or_else(|| format!("{}: hashing stopped", path.display()))
}

/// The imported recording kept as the block's own take: the recording's text becomes the block's text and the file is
/// written as the take whose key names that text, made active unless the block is pinned. `expected` and `expected_key`
/// are the block and its key from before the import: a block edited or voiced meanwhile is refused instead of overwritten.
fn keep_recording(
    p: &SpeechPaths, pid: &str, bid: &str, file: &str, text: &str, whole: bool, samples: &[f32],
    sr: u32, expected: &sp::Block, expected_key: &str, publish: impl FnOnce() -> Result<(), String>,
) -> Result<KeptRecording, String> {
    if sp::says_nothing(text) || sr != speech_jobs::SR || samples.is_empty() {
        return Err(t!("speech-recording-no-text"));
    }
    crate::jobs::check_cancelled()?;
    let dir = speech_jobs::takes_dir(p, pid);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let work = tempfile::tempdir_in(&dir).map_err(|e| e.to_string())?;
    let staged = work.path().join("recording.flac");
    speech_jobs::write_flac(samples, &staged)?;
    let digest = recording_digest(&staged)?;
    let mut published = None;
    let mut guard = None;
    let result = crate::speech::storage::try_edit(&p.workspace, pid, |project| {
        crate::jobs::check_cancelled()?;
        let found = recording_target(p, project, expected, expected_key)?;
        let (voice_name, engine_name) = (project.voice_of(&found).unwrap_or_default(), project.engine_of(&found).to_string());
        let reference = sp::OwnRef { file: file.to_string(), text: text.to_string(), whole };
        let mut probe = found.clone();
        probe.text = text.to_string();
        probe.own_ref = Some(reference.clone());
        let key = speech_jobs::key_for_text(p, project, &probe, text);
        let n = found.takes.iter().map(|t| t.n).max().unwrap_or(0).checked_add(1).ok_or("take number overflow")?;
        let name = format!("{bid}-{n}.flac");
        let path = speech_jobs::takes_dir(p, pid).join(&name);
        if key.starts_with("!dictionary-error") || path.try_exists().map_err(|e| e.to_string())?
            || project.blocks().any(|b| b.takes.iter().any(|t| t.file.eq_ignore_ascii_case(&name)))
        {
            return Err(t!("speech-recording-edited"));
        }
        publish()?;
        guard = Some(crate::speech::storage::publish_recording(&staged, &path, &digest, &mut published)?);
        let (fit_lead, fit_over) = speech_jobs::kept_fit(project, &found, samples.len() as f64 / sr as f64);
        let mut take = sp::Take::default();
        take.n = n;
        take.file = name;
        take.duration = samples.len() as f64 / sr as f64;
        take.key = key.clone();
        take.source = "own".into();
        take.pending_recording = Some(digest.clone());
        take.spoken_lang = Some(speech_jobs::take_language(project, &found));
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
        block.takes.push(take.clone());
        if block.pinned.is_none() {
            block.active = Some(n);
            speech_jobs::clear_review(block);
        }
        Ok(KeptRecording { before: found, pending: block.clone(), take, digest: digest.clone() })
    });
    drop(guard);
    if let (Err(_), Some(path)) = (&result, published) {
        remove_unused(p, pid, &path, &digest)?;
    }
    result
}

/// Undo a kept recording whose mandatory check could not run: the block takes back the text, reference, takes and active
/// take it had, and the take's file goes with it, so an unchecked recording never stands as the block's sound. A script,
/// reference, selection or approval edited after the import is newer than the snapshot and stays.
fn undo_keep_recording(p: &SpeechPaths, pid: &str, kept: &KeptRecording) -> Result<(), String> {
    let before = &kept.before;
    let bid = &before.id;
    let n = kept.take.n;
    let path = speech_jobs::takes_dir(p, pid).join(&kept.take.file);
    let result = crate::speech::storage::try_edit(&p.workspace, pid, |project| {
        let current = project.blocks().find(|b| &b.id == bid);
        if let Some(block) = current {
            if block.takes.iter().any(|t| t.n == n && (t.pending_recording != kept.take.pending_recording
                || t.qc != kept.take.qc || !speech_jobs::same_recording(block, &kept.take)))
                || block.pinned == Some(n) || sp::approved_number(block) == Some(n)
            {
                return Ok(());
            }
        }
        if path.try_exists().map_err(|e| e.to_string())? && recording_digest(&path)? != kept.digest {
            return Ok(());
        }
        let block = project.block_mut(bid).ok_or_else(|| t!("speech-no-block", id = bid.clone()))?;
        if !speech_jobs::same_recording(block, &kept.take) {
            return Ok(());
        }
        let text_untouched = block.text == kept.pending.text;
        let ref_untouched = block.own_ref == kept.pending.own_ref;
        let selected = block.active == Some(n);
        let unchanged = speech_jobs::same_selection(block, &kept.pending);
        block.takes.retain(|take| take.n != n);
        if text_untouched {
            block.text.clone_from(&before.text);
        }
        if ref_untouched {
            block.own_ref.clone_from(&before.own_ref);
        }
        if selected {
            block.active = before.active.filter(|old| {
                before.takes.iter().find(|t| t.n == *old).is_some_and(|take| speech_jobs::same_recording(block, take)
                    && speech_jobs::takes_dir(p, pid).join(&take.file).is_file())
            });
        }
        if selected && unchanged && before.pinned.is_none() {
            let mut restored = block.clone();
            speech_jobs::restore_review(&mut restored, before);
            if speech_jobs::same_selection(&restored, before) {
                speech_jobs::restore_review(block, before);
            }
        }
        Ok(())
    });
    remove_unused(p, pid, &path, &kept.digest)?;
    result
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
    use axum::http::{header, Request};

    #[tokio::test]
    async fn source_note_audio_binds_raw_and_processed_take_to_the_project() {
        use std::fs;
        use tower::ServiceExt;
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let ws = state.workspace.clone();
        let mut project = sp::from_text("Book", "Hello.", "N");
        let block = &mut project.chapters[0].blocks[0];
        block.takes.push(sp::Take { n: 1, file: "voice.wav".into(), duration: 1.0, ..Default::default() });
        block.active = Some(1);
        crate::speech::save(&ws, "book", &project).unwrap();
        let dir = ws.join("book/takes");
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("voice.wav");
        crate::audio::wavio::write_mono_f32(&source, &quiet_speech(24000), 24000).unwrap();
        let original = fs::read(&source).unwrap();
        fs::write(dir.join("other.wav"), &original).unwrap();
        let router = crate::build_router(state);
        let get = |file: &str, query: &str, tags: Option<&axum::http::HeaderMap>| {
            let mut request = Request::get(format!("/projects/book/takes/{file}?{query}"))
                .header("host", "127.0.0.1:8797").header("x-speech-window", "one")
                .header("range", "bytes=0-15");
            if let Some(tags) = tags {
                request = request.header("if-match", &tags["etag"]).header("x-source-if-match", &tags["x-source-etag"]);
            }
            router.clone().oneshot(request.body(axum::body::Body::empty()).unwrap())
        };
        let raw = "source_note=1&note_rev=1";
        let mixed = "source_note=1&note_rev=1&gain=3";
        assert_eq!(get("voice.wav", "source_note=1", None).await.unwrap().status(), StatusCode::BAD_REQUEST);
        assert_eq!(get("other.wav", raw, None).await.unwrap().status(), StatusCode::NOT_FOUND);
        assert_eq!(body(get("other.wav", "", None).await.unwrap(), StatusCode::PARTIAL_CONTENT).await, &original[..16]);
        let first = get("voice.wav", raw, None).await.unwrap();
        let digest = |path: &Path| format!("\"{}\"", recording_digest(path).unwrap());
        assert_eq!(first.headers()["x-project-rev"], "1");
        assert_eq!(first.headers()["etag"], digest(&source));
        assert_eq!(first.headers()["x-source-etag"], digest(&source));
        let processed = get("voice.wav", mixed, None).await.unwrap();
        let tags = processed.headers().clone();
        let preview = fs::read_dir(dir.join(".fx")).unwrap().next().unwrap().unwrap().path();
        assert_eq!(tags["etag"], digest(&preview));
        assert_eq!(tags["x-source-etag"], digest(&source));
        assert_ne!(tags["etag"], tags["x-source-etag"]);
        let check = || get("voice.wav", mixed, Some(&tags));
        let interrupted = check().await.unwrap();
        assert_eq!(interrupted.status(), StatusCode::PARTIAL_CONTENT);
        drop(interrupted);
        let mut bytes = fs::read(&preview).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        let replaced = preview.clone();
        let replacement = bytes.clone();
        let raced = crate::app::SourceNote::during_request(
            move || fs::write(&replaced, &replacement).unwrap(), check(),
        ).await.unwrap();
        assert!(body(raced, StatusCode::PRECONDITION_FAILED).await.is_empty());
        assert!(body(check().await.unwrap(), StatusCode::PRECONDITION_FAILED).await.is_empty());
        assert_eq!(body(processed, StatusCode::PARTIAL_CONTENT).await, &bytes[..16]);
        let mut changed = original.clone();
        *changed.last_mut().unwrap() ^= 1;
        fs::write(&source, &changed).unwrap();
        assert_eq!(get("voice.wav", raw, Some(first.headers())).await.unwrap().status(), StatusCode::PRECONDITION_FAILED);
        changed[0] ^= 1;
        fs::write(&source, changed).unwrap();
        assert_eq!(get("voice.wav", raw, Some(first.headers())).await.unwrap().status(), StatusCode::PRECONDITION_FAILED);
        assert_eq!(body(first, StatusCode::PARTIAL_CONTENT).await, &original[..16]);
        fs::remove_file(&source).unwrap();
        assert_eq!(check().await.unwrap().status(), StatusCode::NOT_FOUND);
        fs::write(&source, original).unwrap();
        crate::speech::edit(&ws, "book", |project| project.chapters[0].blocks[0].text = "Edited.".into()).unwrap();
        assert_eq!(get("voice.wav", raw, None).await.unwrap().status(), StatusCode::PRECONDITION_FAILED);
    }

    const WEBKIT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Safari/605.1.15";
    const CHROME: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/132.0.0.0 Safari/537.36";

    async fn play(path: &Path, linux: bool, ua: &str, query: &str, range: Option<&str>) -> Response {
        let file = path.file_name().unwrap().to_str().unwrap();
        let mut request = Request::builder().uri(format!("/projects/p/takes/{file}?{query}"));
        if !ua.is_empty() {
            request = request.header(header::USER_AGENT, ua);
        }
        if let Some(range) = range {
            request = request.header(header::RANGE, range);
        }
        let req = request.body(axum::body::Body::empty()).unwrap();
        let axum::extract::Query(q) = axum::extract::Query::try_from_uri(req.uri()).unwrap();
        serve_take(path.parent().unwrap(), file.into(), q, req, linux, None).await
    }

    async fn body(response: Response, status: StatusCode) -> Vec<u8> {
        let actual = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(actual, status, "{}", String::from_utf8_lossy(&bytes));
        bytes.to_vec()
    }

    fn assert_centered(bytes: &[u8], sr: u32, expected: &[f32]) {
        let mut reader = hound::WavReader::new(bytes).unwrap();
        assert_eq!((reader.spec().channels, reader.spec().sample_rate, reader.duration()), (2, sr, expected.len() as u32));
        assert!(expected.iter().any(|&s| s != 0.0));
        let mut samples = reader.samples::<f32>();
        for &s in expected {
            assert_eq!(samples.next().unwrap().unwrap(), s);
            assert_eq!(samples.next().unwrap().unwrap(), s);
        }
        assert!(samples.next().is_none());
    }

    #[tokio::test]
    async fn only_linux_webkit_gets_centered_mono_and_ranges_of_the_same_wav() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.wav");
        let raw = [0.25, -0.875, 0.0, 0.125, -0.5];
        crate::audio::wavio::write_mono_f32(&path, &raw, 48_000).unwrap();
        let original = std::fs::read(&path).unwrap();
        for (linux, ua) in [(false, WEBKIT), (true, CHROME), (true, ""), (true, "Linux AppleWebKit/605.1.15"), (true, "unknown")] {
            let bytes = body(play(&path, linux, ua, "", None).await, StatusCode::OK).await;
            assert_eq!(bytes, original);
        }
        let cache = dir.path().join(".fx");
        assert!(!cache.exists());
        let (response, concurrent) = tokio::join!(play(&path, true, WEBKIT, "n=1", None), play(&path, true, WEBKIT, "n=1", None));
        assert_eq!(response.headers()[header::VARY], "User-Agent");
        let full = body(response, StatusCode::OK).await;
        assert_eq!(body(concurrent, StatusCode::OK).await, full);
        assert_centered(&full, 48_000, &raw);
        let cached = std::fs::read_dir(&cache).unwrap().next().unwrap().unwrap().path();
        let stamp = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(&cached).unwrap().set_modified(stamp).unwrap();
        let modified = std::fs::metadata(&cached).unwrap().modified().unwrap();
        for _ in 0..2 {
            let partial = play(&path, true, WEBKIT, "n=1", Some("bytes=-16")).await;
            assert_eq!(partial.headers()[header::CONTENT_RANGE], format!("bytes {}-{}/{}", full.len() - 16, full.len() - 1, full.len()));
            assert_eq!(body(partial, StatusCode::PARTIAL_CONTENT).await, &full[full.len() - 16..]);
        }
        assert_eq!(std::fs::metadata(cached).unwrap().modified().unwrap(), modified);
        assert_eq!(std::fs::read_dir(cache).unwrap().count(), 1);
        assert_eq!(blake3::hash(&std::fs::read(path).unwrap()), blake3::hash(&original));
    }

    #[tokio::test]
    async fn concurrent_mixed_ranges_share_one_complete_preview_per_recipe() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.wav");
        let raw = [0.25, -0.5, 0.125, -0.25].repeat(1200);
        crate::audio::wavio::write_mono_f32(&path, &raw, 24_000).unwrap();
        let cache = dir.path().join(".fx");
        for (ua, channels) in [(CHROME, 1), (WEBKIT, 2)] {
            let (first, second) = tokio::join!(
                play(&path, true, ua, "gain=3", Some("bytes=100-199")),
                play(&path, true, ua, "gain=3", Some("bytes=100-199")),
            );
            let full = body(play(&path, true, ua, "gain=3", None).await, StatusCode::OK).await;
            let wav = hound::WavReader::new(&full[..]).unwrap();
            assert_eq!(wav.spec().channels, channels);
            assert_eq!(wav.duration() as usize, raw.len());
            for response in [first, second] {
                assert_eq!(body(response, StatusCode::PARTIAL_CONTENT).await, &full[100..200]);
            }
            assert_eq!(std::fs::read_dir(&cache).unwrap().count(), channels as usize);
        }
    }

    #[tokio::test]
    async fn only_complete_fresh_previews_are_reused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.wav");
        crate::audio::wavio::write_mono_f32(&path, &[0.25; 120], 24_000).unwrap();
        let cache = dir.path().join(".fx");
        let full = body(play(&path, true, WEBKIT, "", None).await, StatusCode::OK).await;
        let out = std::fs::read_dir(&cache).unwrap().next().unwrap().unwrap().path();
        let mono = std::fs::read(&path).unwrap();
        for damaged in [&full[..0], &full[..full.len() - 8], &mono[..]] {
            std::fs::write(&out, damaged).unwrap();
            let (first, second) = tokio::join!(play(&path, true, WEBKIT, "", None), play(&path, true, WEBKIT, "", None));
            for response in [first, second] {
                assert_eq!(body(response, StatusCode::OK).await, full);
            }
            assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 1);
        }
        crate::audio::wavio::write_dual_mono_f32(&out, &[0.5; 120], 24_000).unwrap();
        std::fs::File::options().write(true).open(&out).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
        assert_eq!(body(play(&path, true, WEBKIT, "", None).await, StatusCode::OK).await, full);
        std::fs::remove_file(&out).unwrap();
        std::fs::create_dir(&out).unwrap();
        assert_eq!(play(&path, true, WEBKIT, "", None).await.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(std::fs::read_dir(cache).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn webkit_duplicates_the_final_mix_and_keeps_the_ordinary_cache_mono() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.wav");
        let sr = 24_000;
        let raw = quiet_speech(sr);
        crate::audio::wavio::write_mono_f32(&path, &raw, sr).unwrap();
        let hash = blake3::hash(&std::fs::read(&path).unwrap());
        let query = "gain=3&fin=0.15&fout=0.2&a=0.5&z=2&level=video";
        let mix = sp::Mix { gain_db: 3.0, fade_in: 0.15, fade_out: 0.2 };
        let (target, peak, _) = speech_jobs::loudness("video").unwrap();
        let expected = take_as_played(raw.clone(), sr, None, &mix, Some([0.5, 2.0]), Some((target, peak, true))).unwrap();
        assert_ne!(expected, raw);
        let ordinary = body(play(&path, true, CHROME, query, None).await, StatusCode::OK).await;
        assert_eq!(hound::WavReader::new(&ordinary[..]).unwrap().spec().channels, 1);
        let mixed = body(play(&path, true, WEBKIT, query, None).await, StatusCode::OK).await;
        assert_centered(&mixed, sr, &expected);
        let plain = body(play(&path, true, WEBKIT, "", None).await, StatusCode::OK).await;
        assert_centered(&plain, sr, &raw);
        let partial = play(&path, true, WEBKIT, query, Some("bytes=100-199")).await;
        assert_eq!(body(partial, StatusCode::PARTIAL_CONTENT).await, &mixed[100..200]);
        assert_eq!(body(play(&path, false, WEBKIT, query, None).await, StatusCode::OK).await, ordinary);
        assert_eq!(blake3::hash(&std::fs::read(path).unwrap()), hash);
    }

    #[tokio::test]
    async fn webkit_never_folds_stereo_or_fills_an_intentionally_empty_channel() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stereo.wav");
        for right in [-0.125, 0.0] {
            let original = crate::audio::wavio::encode_wav(&[0.5, right, -0.75, -right], 44_100, 2);
            std::fs::write(&path, &original).unwrap();
            for query in ["", "gain=3&level=video&a=0&z=1"] {
                let bytes = body(play(&path, true, WEBKIT, query, None).await, StatusCode::OK).await;
                assert_eq!(bytes, original);
            }
            assert_eq!(std::fs::read(&path).unwrap(), original);
        }
        assert!(!dir.path().join(".fx").exists());
    }

    #[tokio::test]
    async fn a_mono_flac_take_plays_centered_without_changing_its_samples() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.flac");
        let raw = [0.25, -0.875, 0.0, 0.125, -0.5].repeat(1000);
        speech_jobs::write_flac(&raw, &path).unwrap();
        let hash = blake3::hash(&std::fs::read(&path).unwrap());
        let bytes = body(play(&path, true, WEBKIT, "", None).await, StatusCode::OK).await;
        assert_centered(&bytes, speech_jobs::SR, &raw);
        assert_eq!(blake3::hash(&std::fs::read(path).unwrap()), hash);
    }

    #[tokio::test]
    async fn unknown_and_broken_inputs_never_publish_a_stereo_preview() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.wav");
        std::fs::write(&path, b"unknown").unwrap();
        assert_eq!(body(play(&path, true, WEBKIT, "", None).await, StatusCode::OK).await, b"unknown");
        std::fs::write(&path, b"RIFFbroken").unwrap();
        assert_eq!(play(&path, true, WEBKIT, "", None).await.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!dir.path().join(".fx").exists());
    }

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

    #[tokio::test]
    async fn only_one_upload_of_the_same_revision_can_publish_the_reference() {
        use axum::{body::Body, routing::post, Router};
        use tower::ServiceExt;
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let ws = state.workspace.clone();
        let book = sp::from_text("Book", "Old.", "N");
        let id = &book.chapters[0].blocks[0].id;
        crate::speech::save(&ws, "book", &book).unwrap();
        let app = Router::new().route("/projects/{pid}/blocks/{bid}/ref", post(own_ref)).with_state(state);
        let request = |body| Request::post(format!("/projects/book/blocks/{id}/ref"))
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=clip").body(body).unwrap();
        let upload = |audio: &[u8], text: &str| {
            let mut bytes = format!("--clip\r\nContent-Disposition: form-data; name=\"text\"\r\n\r\n{text}\r\n--clip\r\nContent-Disposition: form-data; name=\"file\"; filename=\"sample.wav\"\r\n\r\n").into_bytes();
            bytes.extend_from_slice(audio);
            bytes.extend_from_slice(b"\r\n--clip--\r\n");
            bytes
        };
        let initial = crate::speech::load(&ws, "book").unwrap();
        for invalid in [&b""[..], b"not a WAV"] {
            let response = app.clone().oneshot(request(Body::from(upload(invalid, "Invalid.")))).await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_eq!(crate::speech::load(&ws, "book").unwrap(), initial);
        }
        let audio = crate::audio::wavio::encode_wav(&quiet_speech(24000), 24000, 1);
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let send = |text: &str| {
            let bytes = upload(&audio, text);
            let ready = barrier.clone();
            let body = Body::from_stream(async_stream::stream! {
                ready.wait().await;
                yield Ok::<_, std::io::Error>(axum::body::Bytes::from(bytes));
            });
            app.clone().oneshot(request(body))
        };
        let (first, second) = tokio::join!(send("First."), send("Second."));
        let statuses = (first.unwrap().status(), second.unwrap().status());
        let winner = match statuses {
            (StatusCode::OK, StatusCode::CONFLICT) => "First.",
            (StatusCode::CONFLICT, StatusCode::OK) => "Second.",
            _ => panic!("unexpected upload results: {statuses:?}"),
        };
        let saved = crate::speech::load(&ws, "book").unwrap();
        let block = &saved.chapters[0].blocks[0];
        let reference = block.own_ref.as_ref().unwrap();
        assert_eq!(reference.text, winner);
        assert_eq!(block.text, "Old.");
        let dir = ws.join("book/refs");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert_eq!(reference.file, format!("{}.wav", recording_digest(&dir.join(&reference.file)).unwrap()));
    }

    #[test]
    fn replaced_decoded_clip_and_late_writer_failure_leave_no_links_and_allow_retry() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let p = recording_paths(root.path());
        let book = sp::from_text("Book", "Original.", "N");
        let id = &book.chapters[0].blocks[0].id;
        crate::speech::save(&p.workspace, "book", &book).unwrap();
        let load = || crate::speech::load(&p.workspace, "book").unwrap();
        let initial = load();
        let upload = |keep| {
            let (target, lang) = recording_snapshot(&p, &load(), id).unwrap();
            let bytes = crate::audio::wavio::encode_wav(&quiet_speech(24000), 24000, 1);
            import_recording(&p, "book", target, &bytes, "clip.wav", "Given.", keep, &lang, |_, _| panic!("explicit text")).unwrap()
        };
        let dir = p.workspace.join("book");
        let bad = upload(true);
        let wav = bad.work.path().join("decoded.wav");
        let mut bytes = fs::read(&wav).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(wav, bytes).unwrap();
        assert!(bad.keep(&p, "book", false, |_| -> Result<(), String> { panic!("changed WAV") }).is_err());
        drop(bad);
        assert_eq!(load(), initial);
        let blocked = dir.join("project.json.tmp");
        fs::create_dir(&blocked).unwrap();
        assert!(upload(true).keep(&p, "book", false, |_| -> Result<(), String> { panic!("unsaved project") }).is_err());
        fs::remove_dir(blocked).unwrap();
        assert_eq!(load(), initial);
        for folder in ["refs", "takes"] {
            assert_eq!(fs::read_dir(dir.join(folder)).unwrap().count(), 0);
        }
        assert_eq!(upload(true).keep(&p, "book", false, |_| Err::<(), _>(crate::jobs::CANCELLED.to_string())).unwrap_err(), crate::jobs::CANCELLED);
        assert_eq!(load(), initial);
        let retry = upload(false);
        let destination = dir.join("refs").join(&retry.file);
        let mut unrelated = fs::read(retry.work.path().join("decoded.wav")).unwrap();
        *unrelated.last_mut().unwrap() ^= 1;
        fs::write(&destination, &unrelated).unwrap();
        assert!(retry.reference(&p, "book", true).is_err());
        assert_eq!(fs::read(&destination).unwrap(), unrelated);
        assert_eq!(load(), initial);
        fs::remove_file(&destination).unwrap();
        retry.reference(&p, "book", true).unwrap();
        let saved = load();
        let reference = saved.chapters[0].blocks[0].own_ref.as_ref().unwrap();
        assert_eq!(reference.file, retry.file);
        assert_eq!(reference.text, "Given.");
        assert!(reference.whole);
    }

    fn keep_recording(p: &SpeechPaths, pid: &str, bid: &str, file: &str, text: &str, whole: bool, samples: &[f32], sr: u32, expected: &sp::Block, expected_key: &str) -> Result<KeptRecording, String> {
        super::keep_recording(p, pid, bid, file, text, whole, samples, sr, expected, expected_key, || Ok(()))
    }

    #[test]
    fn concurrent_references_use_the_block_language_and_the_decoded_digest() {
        let root = tempfile::tempdir().unwrap();
        let p = recording_paths(root.path());
        let mut project = sp::from_lines("Book", "Hello.\nПривет.", "N");
        project.settings.lang = "auto".into();
        project.chapters[0].blocks[0].lang = "fr".into();
        crate::speech::save(&p.workspace, "pid", &project).unwrap();
        let ids = project.chapters[0].blocks.iter().map(|b| b.id.clone()).collect::<Vec<_>>();
        let load = || crate::speech::load(&p.workspace, "pid").unwrap();
        let upload = |i: usize, value: f32, text: &str| {
            let (expected, lang) = recording_snapshot(&p, &load(), &ids[i]).unwrap();
            let bytes = crate::audio::wavio::encode_wav(&vec![value; 24000], 24000, 1);
            import_recording(&p, "pid", expected, &bytes, "voice.wav", text, false, &lang, |file, language| {
                assert!(text.is_empty() && file.is_file());
                assert_eq!(language, ["fr", "ru"][i]);
                Ok("sample".into())
            }).unwrap()
        };
        std::thread::scope(|scope| {
            for i in 0..2 {
                let upload = &upload;
                let p = &p;
                scope.spawn(move || upload(i, 0.25, "").reference(p, "pid", false).unwrap());
            }
        });
        let refs = p.workspace.join("pid/refs");
        assert_eq!(std::fs::read_dir(&refs).unwrap().count(), 1);
        let first = load().chapters[0].blocks[0].own_ref.clone().unwrap();
        let other = upload(0, 0.5, "given");
        assert_ne!(first.file, other.file);
        assert_eq!(first.file, format!("{}.wav", recording_digest(&refs.join(&first.file)).unwrap()));
        other.reference(&p, "pid", true).unwrap();
        drop(other);
        assert_eq!(load().chapters[0].blocks[0].own_ref.as_ref().unwrap().text, "given");
        for change in ["key", "cue", "pin", "reference", "delete"] {
            let stale = upload(0, 0.75, "given");
            crate::speech::edit(&p.workspace, "pid", |project| {
                let b = project.block_mut(&ids[0]).unwrap();
                match change {
                    "key" => b.direction = "quiet".into(),
                    "cue" => b.start = Some(1.0),
                    "pin" => {
                        b.takes.push(sp::Take { n: 1, ..Default::default() });
                        b.pinned = Some(1);
                    }
                    "reference" => b.own_ref = None,
                    _ => { project.chapters[0].blocks.remove(0); }
                }
            }).unwrap();
            let before = load();
            assert!(stale.reference(&p, "pid", false).is_err());
            assert_eq!(load(), before);
        }
        assert_eq!(std::fs::read_dir(refs).unwrap().count(), 2);
    }

    #[test]
    fn own_recording_waits_for_real_publication_and_rolls_back_only_its_changes() {
        use crate::app::recognition::Heard;
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let p = recording_paths(root.path());
        fs::create_dir_all(&p.models_root).unwrap();
        fs::write(p.models_root.join("active.json"), r#"{"asr_backend":"cpu","asr_engine":"gigaam","asr":"v4"}"#).unwrap();
        let bytes = crate::audio::wavio::encode_wav(&quiet_speech(24000), 24000, 1);
        let mut project = sp::from_text("Book", "Old.", "N");
        project.settings.lang = "en".into();
        project.settings.qc.similarity = true;
        project.settings.qc.heuristics.clear();
        project.settings.voice = Some("Narrator".into());
        let b = &mut project.chapters[0].blocks[0];
        b.lang = "ru".into();
        b.active = Some(1);
        b.review = "approved".into();
        b.own_ref = Some(sp::OwnRef { file: "old.wav".into(), ..Default::default() });
        b.takes.push(sp::Take { n: 1, file: "old.flac".into(), duration: 1.0, ..Default::default() });
        let bid = b.id.clone();
        for scenario in ["ok", "cue", "pin", "defect", "empty", "markup", "cancel", "error", "edit", "active", "deleted", "removed", "replace"] {
            let pid = scenario;
            let mut project = project.clone();
            let b = project.block_mut(&bid).unwrap();
            if scenario == "pin" { b.pinned = Some(1); }
            if scenario == "cue" {
                b.start = Some(0.0);
                b.end = Some(0.2);
                project.settings.timeline = true;
                project.chapters[0].blocks.push(sp::Block {
                    id: "following".into(), text: "Next.".into(), start: Some(0.2), end: Some(1.0), ..Default::default()
                });
            }
            crate::speech::save(&p.workspace, pid, &project).unwrap();
            let load = || crate::speech::load(&p.workspace, pid).unwrap();
            let before = load();
            let refs = p.workspace.join(pid).join("refs");
            let takes = speech_jobs::takes_dir(&p, pid);
            fs::create_dir_all(&refs).unwrap();
            fs::create_dir_all(&takes).unwrap();
            fs::write(refs.join("old.wav"), b"old").unwrap();
            fs::write(takes.join("old.flac"), b"old").unwrap();
            let (expected, lang) = recording_snapshot(&p, &before, &bid).unwrap();
            let imported = import_recording(&p, pid, expected, &bytes, "clip.wav", "", true, &lang, |_, lang| {
                assert_eq!(lang, "ru");
                Ok("кот дом сад".into())
            }).unwrap();
            let result = imported.keep(&p, pid, false, |kept| {
                let pending = load();
                assert_eq!(kept.take.spoken_lang.as_deref(), Some("ru"));
                if scenario != "pin" {
                    assert_eq!(speech_jobs::export_check(&p, pid, &pending)[0]["state"], "pending");
                }
                if matches!(scenario, "edit" | "active" | "deleted" | "removed") {
                    crate::speech::edit(&p.workspace, pid, |project| {
                        let b = project.block_mut(&bid).unwrap();
                        match scenario {
                            "edit" => b.text = "later".into(),
                            "active" => b.active = None,
                            "removed" => { b.takes.remove(0); }
                            _ => project.chapters[0].blocks.clear(),
                        }
                    }).unwrap();
                }
                if scenario == "replace" {
                    fs::write(takes.join(&kept.take.file), vec![1; kept.take.bytes as usize]).unwrap();
                }
                let listen: fn(&Path) -> Result<Heard, String> = match scenario {
                    "cancel" | "removed" => |_| Err(crate::jobs::CANCELLED.into()),
                    "error" => |_| Err("ASR refused".into()),
                    "empty" => |_| Ok(Heard { text: String::new(), words: vec![] }),
                    "markup" => |_| Ok(Heard { text: "[pause 1s]".into(), words: vec![] }),
                    "defect" => |_| Ok(Heard { text: "совсем другие слова".into(), words: vec![] }),
                    _ => |_| Ok(Heard { text: "кот дом сад".into(), words: vec![] }),
                };
                speech_jobs::check_recording(&p, pid, &kept.pending, &kept.take, Some(listen))
            });
            drop(imported);
            let after = load();
            assert_eq!(fs::read(takes.join("old.flac")).unwrap(), b"old");
            assert_eq!(fs::read(refs.join("old.wav")).unwrap(), b"old");
            if matches!(scenario, "ok" | "cue" | "pin" | "defect") {
                assert_eq!(result, Ok(2), "{scenario}");
                let block = &after.chapters[0].blocks[0];
                let take = &block.takes[1];
                assert!(take.pending_recording.is_none());
                assert!(take.qc.as_ref().unwrap().text_checked);
                let problems = speech_jobs::export_check(&p, pid, &after);
                match scenario {
                    "cue" => assert!(take.fit_over && problems.iter().any(|v| v["block"] == bid && v["state"] == "duration"), "{problems:?}"),
                    "defect" => assert_eq!(problems[0]["state"], "failed"),
                    "pin" => assert!(sp::active_approved(block) && block.active == Some(1)),
                    _ => assert!(problems.is_empty(), "{problems:?}"),
                }
            } else {
                let error = result.unwrap_err();
                if scenario == "replace" {
                    assert_eq!(error, t!("speech-recording-edited"));
                    assert_eq!(speech_jobs::export_check(&p, pid, &after)[0]["state"], "pending");
                    continue;
                }
                assert_eq!(fs::read_dir(&refs).unwrap().count(), 1, "{scenario}");
                assert_eq!(fs::read_dir(&takes).unwrap().count(), 1, "{scenario}");
                match scenario {
                    "deleted" => assert_eq!(after.blocks().count(), 0),
                    "edit" => assert_eq!(after.chapters[0].blocks[0].text, "later"),
                    "active" | "removed" => assert_eq!(after.chapters[0].blocks[0].active, None),
                    _ => assert_eq!(after, before, "{scenario}"),
                }
                match scenario {
                    "empty" | "markup" => assert_eq!(error, t!("speech-recording-no-text")),
                    "cancel" => assert_eq!(error, crate::jobs::CANCELLED),
                    "error" => assert!(error.contains("ASR refused")),
                    _ => {}
                }
            }
        }
    }

    fn expected_block(p: &SpeechPaths, pid: &str, bid: &str) -> (sp::Block, String) {
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap().clone();
        (block, speech_jobs::keys(p, &project).remove(bid).unwrap_or_default())
    }

    #[test]
    fn keep_rejects_reapproval_during_upload() {
        let root = tempfile::tempdir().unwrap();
        let p = recording_paths(root.path());
        let mut project = sp::from_text("Book", "Old.", "N");
        let block = &mut project.chapters[0].blocks[0];
        let bid = block.id.clone();
        block.takes.push(sp::Take { n: 1, file: "old.flac".into(), duration: 1.0, ..Default::default() });
        block.active = Some(1);
        block.review = "approved".into();
        crate::speech::save(&p.workspace, "pid", &project).unwrap();
        let (expected, key) = expected_block(&p, "pid", &bid);
        assert!(expected.approved_take_inferred);
        crate::speech::edit(&p.workspace, "pid", |project| {
            project.block_mut(&bid).unwrap().approved_take_inferred = false;
        }).unwrap();
        let result = keep_recording(&p, "pid", &bid, "rec.wav", "New.", false, &quiet_speech(24_000), 24_000, &expected, &key);
        assert_eq!(result.unwrap_err(), t!("speech-recording-edited"));
        let (current, _) = expected_block(&p, "pid", &bid);
        assert_eq!((current.active, current.approved_take, current.approved_take_inferred), (Some(1), Some(1), false));
        assert!(!speech_jobs::takes_dir(&p, "pid").join(format!("{bid}-2.flac")).exists());
    }

    #[test]
    fn undo_kept_recording_restores_only_the_original_approval() {
        let root = tempfile::tempdir().unwrap();
        let p = recording_paths(root.path());
        let mut project = sp::from_text("Book", "Old.", "N");
        let block = &mut project.chapters[0].blocks[0];
        let bid = block.id.clone();
        block.own_ref = Some(sp::OwnRef { file: "old.wav".into(), text: "Old.".into(), whole: true });
        block.takes.push(sp::Take { n: 1, file: "first.flac".into(), duration: 1.0, ..Default::default() });
        block.active = Some(1);
        block.review = "approved".into();
        let samples = quiet_speech(24_000);
        for scenario in ["legacy", "reused", "approved", "pinned", "changed_file", "new_ref"] {
            let pid = sp::new_id();
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            let (expected, key) = expected_block(&p, &pid, &bid);
            let dir = speech_jobs::takes_dir(&p, &pid);
            let kept = keep_recording(&p, &pid, &bid, "rec.wav", "New.", false, &samples, 24_000, &expected, &key).unwrap();
            let path = dir.join(&kept.take.file);
            std::fs::write(dir.join("first.flac"), b"original").unwrap();
            let (pending, _) = expected_block(&p, &pid, &bid);
            assert_eq!((pending.active, pending.review.as_str(), pending.approved_take, pending.approved_take_inferred), (Some(2), "", None, false));
            crate::speech::edit(&p.workspace, &pid, |project| {
                let block = project.block_mut(&bid).unwrap();
                match scenario {
                    "reused" => block.takes[0].file = "another.flac".into(),
                    "approved" => {
                        block.review = "approved".into();
                        block.approved_take = Some(2);
                    }
                    "pinned" => block.pinned = Some(2),
                    "changed_file" => std::fs::write(&path, vec![0; kept.take.bytes as usize]).unwrap(),
                    "new_ref" => block.own_ref.as_mut().unwrap().whole = true,
                    _ => {}
                }
            }).unwrap();
            undo_keep_recording(&p, &pid, &kept).unwrap();
            let (after, _) = expected_block(&p, &pid, &bid);
            assert_eq!(std::fs::read(dir.join("first.flac")).unwrap(), b"original");
            assert_eq!(path.exists(), matches!(scenario, "approved" | "pinned" | "changed_file"));
            match scenario {
                "legacy" => assert_eq!(after, expected),
                "reused" => {
                    assert_eq!((after.active, after.approved_take, after.approved_take_inferred), (None, None, false));
                    assert!(after.review.is_empty());
                }
                "approved" => assert_eq!((after.active, sp::approved_number(&after), after.approved_take_inferred), (Some(2), Some(2), false)),
                "pinned" => assert_eq!((after.pinned, after.active, after.approved_take), (Some(2), Some(2), None)),
                "changed_file" => assert_eq!(after, pending),
                "new_ref" => {
                    assert_eq!(after.own_ref.unwrap().file, "rec.wav");
                    assert_eq!(after.approved_take, None);
                }
                _ => unreachable!(),
            }
        }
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
        let n = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, sr, &expected, &expected_key).unwrap().take.n;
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
        let kept = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, sr, &expected, &expected_key).unwrap();
        let n = kept.take.n;
        let file = format!("{bid}-{n}.flac");
        assert!(speech_jobs::takes_dir(&p, pid).join(&file).exists());
        undo_keep_recording(&p, pid, &kept).unwrap();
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
        let kept = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, 24_000, &expected, &expected_key).unwrap();
        let n = kept.take.n;
        crate::speech::edit(&p.workspace, pid, |project| {
            project.block_mut(&bid).unwrap().review = "fix".into();
        })
        .unwrap();
        undo_keep_recording(&p, pid, &kept).unwrap();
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
        let samples = quiet_speech(24_000);
        let text = "Новый текст записи.";
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let kept = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, 24_000, &expected, &expected_key).unwrap();
        let n = kept.take.n;
        let file = format!("{bid}-{n}.flac");
        crate::speech::edit(&p.workspace, pid, |project| {
            project.chapters[0].blocks.retain(|b| b.id != bid);
        })
        .unwrap();
        let e = undo_keep_recording(&p, pid, &kept).unwrap_err();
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
        let samples = quiet_speech(24_000);
        let text = "Новый текст записи.";
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let kept = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, 24_000, &expected, &expected_key).unwrap();
        let n = kept.take.n;
        let file = format!("{bid}-{n}.flac");
        crate::speech::edit(&p.workspace, pid, |project| {
            let block = project.block_mut(&bid).unwrap();
            block.takes.clear();
            block.takes.push(sp::Take { n, file: file.clone(), source: "ab".into(), duration: 1.0, ..Default::default() });
            block.active = Some(n);
        })
        .unwrap();
        std::fs::write(speech_jobs::takes_dir(&p, pid).join(&file), b"newer take").unwrap();
        undo_keep_recording(&p, pid, &kept).unwrap();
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
    if let Err(error) = AppState::check_import(&st.workspace, &pid) {
        return AppState::import_error(error);
    }
    let ws = st.workspace.clone();
    let id = pid.clone();
    let name = file.clone();
    let note = match crate::app::SourceNote::prepare(req.uri(), ws.clone(), move |expected, _| {
        let dir = ws.join(&id);
        if super::project_revision_at(&dir).map_err(|_| StatusCode::NOT_FOUND)? != expected {
            return Err(StatusCode::PRECONDITION_FAILED);
        }
        let project = crate::speech::load(&ws, &id).map_err(|_| StatusCode::NOT_FOUND)?;
        if name.contains(':') || !project.blocks().any(|block| block.takes.iter().any(|take| take.file == name)) {
            return Err(StatusCode::NOT_FOUND);
        }
        if super::project_revision_at(&dir).map_err(|_| StatusCode::NOT_FOUND)? != expected {
            return Err(StatusCode::PRECONDITION_FAILED);
        }
        let path = dir.join("takes").join(&name);
        Ok((path.clone(), path))
    }).await {
        Ok(note) => note,
        Err(status) => return status.into_response(),
    };
    serve_take(&st.workspace.join(pid).join("takes"), file, q, req, cfg!(target_os = "linux"), note).await
}

fn webkit_gtk(headers: &axum::http::HeaderMap) -> bool {
    let Some(ua) = headers.get(axum::http::header::USER_AGENT).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    ua.contains("Linux")
        && ua.contains("AppleWebKit/")
        && (ua.contains("WebKitGTK/") || (ua.contains("Version/") && ua.contains("Safari/")))
        && !["Chrome/", "Chromium/", "Edg/", "OPR/", "Android"].iter().any(|token| ua.contains(token))
}

fn decode_mono_flac(path: &Path) -> Result<(Vec<f32>, u32), String> {
    let tmp = tempfile::Builder::new().prefix("take-flac-").tempdir().map_err(|e| e.to_string())?;
    let wav = tmp.path().join("take.wav");
    // No -ac or -ar: keep the native rate and verify the actual decoder output before any downmix.
    let output = dub_core::proc::output(dub_core::proc::host_command("ffmpeg")
        .args(["-v", "error", "-xerror", "-i"]).arg(path)
        .args(["-map", "0:a:0", "-c:a", "pcm_f32le"]).arg(&wav))
        .map_err(|e| t!("common-ffmpeg-start", error = e.to_string()))?;
    if !output.status.success() {
        return Err(t!("common-ffmpeg-exit", code = format!("{:?}", output.status.code()), tail = String::from_utf8_lossy(&output.stderr).into_owned()));
    }
    if crate::audio::wavio::take_audio(&wav)? != crate::audio::wavio::TakeAudio::Wav(1) {
        return Err(format!("expected mono FLAC: {}", path.display()));
    }
    crate::audio::wavio::read_mono_f32(&wav)
}

fn fresh_preview(path: &Path, modified: std::time::SystemTime, channels: u16) -> Result<bool, String> {
    use std::io::{ErrorKind, Seek};

    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(error(e)),
    };
    let meta = file.metadata().map_err(error)?;
    if !meta.is_file() {
        return Err(format!("not a preview file: {}", path.display()));
    }
    if meta.len() < 44 || meta.modified().map_err(error)? < modified {
        return Ok(false);
    }
    let reader = match hound::WavReader::new(&mut file) {
        Ok(reader) => reader,
        Err(hound::Error::IoError(e)) if e.kind() != ErrorKind::UnexpectedEof => return Err(error(e)),
        Err(_) => return Ok(false),
    };
    let spec = reader.spec();
    let samples = reader.len();
    // The header can still advertise a complete data chunk after a truncated write.
    Ok(spec.channels == channels && spec.sample_rate > 0 && spec.sample_format == hound::SampleFormat::Float
        && spec.bits_per_sample == 32 && samples > 0 && samples % u32::from(channels) == 0
        && file.stream_position().map_err(error)? + u64::from(samples) * 4 == meta.len())
}

async fn serve_take(dir: &Path, file: String, q: std::collections::HashMap<String, String>, req: axum::http::Request<axum::body::Body>, linux: bool, note: Option<crate::app::SourceNote>) -> Response {
    use crate::audio::wavio::{self, TakeAudio};

    let path = dir.join(&file);
    if note.is_none() && !path.is_file() {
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
    let webkit = linux && webkit_gtk(req.headers());
    let rendering_note = note.clone();
    let is_note = note.is_some();
    let serve = |path: std::path::PathBuf| async move {
        let mut response = match note {
            Some(note) => note.serve(req, Some(path)).await,
            None => crate::app::serve_file_range(&path, req, None).await,
        };
        if linux {
            response.headers_mut().append(axum::http::header::VARY, axum::http::HeaderValue::from_static("User-Agent"));
        }
        response
    };
    if !webkit && fx.is_none() && mix.is_flat() && level.is_none() {
        return serve(path).await;
    }
    let rendered = joined(
        tokio::task::spawn_blocking(move || -> Result<std::path::PathBuf, String> {
            let source_stamp = || -> Result<(std::time::SystemTime, u64), String> {
                let meta = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                Ok((meta.modified().map_err(|e| format!("{}: {e}", path.display()))?, meta.len()))
            };
            let stamp = source_stamp()?;
            let source = webkit.then(|| wavio::take_audio(&path)).transpose()?;
            let dir = path.parent().unwrap_or(Path::new(".")).join(".fx");
            let channels = if webkit { 2 } else { 1 };
            let mut recipe = format!("take-v2 {source:?}->{channels} {stamp:?} {fx:?} {mix:?} {cut:?} {level:?}");
            if let Some(note) = &rendering_note {
                recipe.push_str(note.tag());
                if dir.try_exists().map_err(|e| e.to_string())? {
                    let parent = path.parent().unwrap().canonicalize().map_err(|e| e.to_string())?;
                    if dir.canonicalize().map_err(|e| e.to_string())? != parent.join(".fx") {
                        return Err("invalid preview directory".into());
                    }
                }
            }
            let key = blake3::hash(recipe.as_bytes());
            let out = dir.join(format!("{file}.{}.wav", &key.to_hex()[..16]));
            // Windows cannot replace an open file. The recipe stripe protects the header
            // checks and publication, never decoding, rendering or serving.
            static PUBLISH: [std::sync::Mutex<()>; 256] = [const { std::sync::Mutex::new(()) }; 256];
            let publication = &PUBLISH[key.as_bytes()[0] as usize];
            {
                let _guard = publication.lock().map_err(|e| e.to_string())?;
                if fresh_preview(&out, stamp.0, channels)? {
                    return Ok(out);
                }
            }
            let frozen = rendering_note.as_ref().map(|note| note.decoder_input()).transpose().map_err(|e| e.to_string())?;
            let input = frozen.as_ref().map_or(path.as_path(), |file| file.path());
            let (samples, sr) = match source {
                Some(TakeAudio::Wav(1)) => wavio::read_mono_f32(input)?,
                Some(TakeAudio::Flac(1)) => decode_mono_flac(input)?,
                Some(_) => return Ok(path),
                None => {
                    let tmp = tempfile::Builder::new().prefix("take-fx-").tempdir().map_err(|e| e.to_string())?;
                    let wav = tmp.path().join("take.wav");
                    crate::audio::media::extract_audio(input, &wav, crate::speech::jobs::SR, 1)?;
                    wavio::read_mono_f32(&wav)?
                }
            };
            let done = take_as_played(samples, sr, fx.as_deref(), &mix, cut, level)?;
            if done.is_empty() {
                return Err(format!("empty preview: {}", path.display()));
            }
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let part = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?.into_temp_path();
            if webkit {
                wavio::write_dual_mono_f32(&part, &done, sr)?;
            } else {
                wavio::write_mono_f32(&part, &done, sr)?;
            }
            let _guard = publication.lock().map_err(|e| e.to_string())?;
            if let Some(note) = &rendering_note {
                note.verify().map_err(|status| status.to_string())?;
            }
            if source_stamp()? != stamp {
                return Err(format!("take changed during rendering: {}", path.display()));
            }
            if fresh_preview(&out, stamp.0, channels)? {
                part.close().map_err(|e| format!("discard duplicate preview: {e}"))?;
            } else {
                part.persist(&out).map_err(|e| format!("{}: {e}", out.display()))?;
            }
            Ok(out)
        })
        .await,
    );
    match rendered {
        Ok(Ok(out)) => serve(out).await,
        Ok(Err(_)) if is_note => StatusCode::PRECONDITION_FAILED.into_response(),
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
    if let Err(error) = AppState::check_import(&st.workspace, &pid) {
        return AppState::import_error(error);
    }
    peaks_of(st.workspace.join(&pid).join("takes").join(&file)).await
}

/// GET /projects/{pid}/media/{file}/peaks — a track clip's sound as the track editor draws it, as a take's.
pub async fn media_peaks(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>) -> Response {
    if !sp::is_pid(&pid) || !safe_file(&file) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", file);
    }
    if let Err(error) = AppState::check_import(&st.workspace, &pid) {
        return AppState::import_error(error);
    }
    peaks_of(crate::speech::tracks::media_dir(&st.workspace, &pid).join(&file)).await
}

/// GET /projects/{pid}/media/{file} — a track clip's sound file, to listen to.
pub async fn media_file(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>, req: axum::http::Request<axum::body::Body>) -> Response {
    if !sp::is_pid(&pid) || !safe_file(&file) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", file);
    }
    if let Err(error) = AppState::check_import(&st.workspace, &pid) {
        return AppState::import_error(error);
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
